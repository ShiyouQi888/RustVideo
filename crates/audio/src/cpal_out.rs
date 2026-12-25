//! cpal audio output: the playback master clock.
//!
//! Opens the default
//! output device, runs a `fill(&mut [f32], channels)` callback on the audio thread, and counts
//! the frames the device consumed (`played_frames`) — the value a [`ClockSource`] exposes so
//! playback follows the sound card.
//!
//! `cpal::Stream` is `!Send`, so this type lives on the thread that opened it (the demo main
//! loop). A stream that fails sets `failed`; `played_frames()` then reports `None`, and the
//! player's clock falls back to wall time (graceful degradation lives in `rv-playback`).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, TryLockError};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};

use rv_playback::clock::ClockSource;

/// The mixer callback handed to [`CpalOut::start`]: interleaved `f32` samples and channel count.
pub type Fill = Box<dyn FnMut(&mut [f32], usize) + Send>;

/// A cpal output stream and its played-frames counter.
pub struct CpalOut {
    stream: Option<cpal::Stream>,
    fill: Option<Arc<Mutex<Fill>>>,
    played: Arc<AtomicU64>,
    failed: Arc<AtomicBool>,
    rate: u32,
    channels: u16,
}

impl CpalOut {
    /// Open the host's default output device and read its default configuration. No stream is
    /// started until [`start`](Self::start); fails when there is no output device.
    pub fn new() -> Result<Self, String> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| "no audio output device found".to_string())?;
        let cfg = device
            .default_output_config()
            .map_err(|e| format!("audio output device has no default configuration: {e}"))?;
        let rate = cfg.sample_rate().0;
        let channels = cfg.channels();
        if rate == 0 || channels == 0 {
            return Err("the audio output device reported an invalid rate or channel count".into());
        }
        Ok(Self {
            stream: None,
            fill: None,
            played: Arc::new(AtomicU64::new(0)),
            failed: Arc::new(AtomicBool::new(false)),
            rate,
            channels,
        })
    }

    /// The device sample rate (frames per second) the mixer and clock must use.
    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    /// The device output channel count (what `fill` receives).
    pub fn channels(&self) -> usize {
        usize::from(self.channels)
    }

    /// Frames played since [`start`](Self::start); `None` when no stream is running or it failed.
    pub fn played_frames(&self) -> Option<u64> {
        if self.stream.is_some() && !self.failed.load(Ordering::SeqCst) {
            Some(self.played.load(Ordering::SeqCst))
        } else {
            None
        }
    }

    /// Start playing `fill` on the device. Resets the played-frames clock to zero and returns the
    /// device sample rate (matching [`sample_rate`](Self::sample_rate)).
    pub fn start(&mut self, fill: Fill) -> Result<u32, String> {
        self.stop();
        self.played.store(0, Ordering::SeqCst);
        self.failed.store(false, Ordering::SeqCst);

        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| "no audio output device found".to_string())?;
        let cfg = device
            .default_output_config()
            .map_err(|e| format!("audio output device has no default configuration: {e}"))?;
        if cfg.sample_rate().0 != self.rate || cfg.channels() != self.channels {
            return Err(format!(
                "the audio device configuration changed ({} Hz, {} ch); reopen the output",
                cfg.sample_rate().0,
                cfg.channels()
            ));
        }
        let config: StreamConfig = cfg.clone().into();
        let fill = Arc::new(Mutex::new(fill));
        let stream = build_stream(
            &device,
            &config,
            cfg.sample_format(),
            fill.clone(),
            self.played.clone(),
            self.failed.clone(),
        )?;
        stream
            .play()
            .map_err(|e| format!("cannot start audio output: {e}"))?;
        self.stream = Some(stream);
        self.fill = Some(fill);
        Ok(self.rate)
    }

    /// Stop and drop the stream (the played-frames clock becomes unavailable until next start).
    pub fn stop(&mut self) {
        self.stream = None;
        self.fill = None;
    }
}

impl ClockSource for CpalOut {
    fn played_frames(&self) -> Option<u64> {
        CpalOut::played_frames(self)
    }
    fn sample_rate(&self) -> u32 {
        CpalOut::sample_rate(self)
    }
}

fn build_stream(
    device: &cpal::Device,
    config: &StreamConfig,
    format: SampleFormat,
    fill: Arc<Mutex<Fill>>,
    played: Arc<AtomicU64>,
    failed: Arc<AtomicBool>,
) -> Result<cpal::Stream, String> {
    let channels = usize::from(config.channels);
    let stream = match format {
        SampleFormat::F32 => {
            let f = fill.clone();
            let p = played.clone();
            let fl = failed.clone();
            device.build_output_stream(
                config,
                move |buf: &mut [f32], _| render(&f, buf, channels, &p, &fl),
                err_callback(failed.clone()),
                None,
            )
        }
        SampleFormat::I8 => converted::<i8>(device, config, fill, played, failed),
        SampleFormat::I16 => converted::<i16>(device, config, fill, played, failed),
        SampleFormat::I24 => converted::<cpal::I24>(device, config, fill, played, failed),
        SampleFormat::I32 => converted::<i32>(device, config, fill, played, failed),
        SampleFormat::I64 => converted::<i64>(device, config, fill, played, failed),
        SampleFormat::U8 => converted::<u8>(device, config, fill, played, failed),
        SampleFormat::U16 => converted::<u16>(device, config, fill, played, failed),
        SampleFormat::U32 => converted::<u32>(device, config, fill, played, failed),
        SampleFormat::U64 => converted::<u64>(device, config, fill, played, failed),
        SampleFormat::F64 => converted::<f64>(device, config, fill, played, failed),
        other => return Err(format!("unsupported audio sample format {other:?}")),
    };
    stream.map_err(|e| format!("cannot open audio output stream: {e}"))
}

fn err_callback(failed: Arc<AtomicBool>) -> impl FnMut(cpal::StreamError) {
    move |e| {
        failed.store(true, Ordering::SeqCst);
        log::warn!("audio output stream error: {e}");
    }
}

fn converted<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: &StreamConfig,
    fill: Arc<Mutex<Fill>>,
    played: Arc<AtomicU64>,
    failed: Arc<AtomicBool>,
) -> Result<cpal::Stream, cpal::BuildStreamError> {
    let channels = usize::from(config.channels);
    let mut scratch: Vec<f32> = Vec::new();
    let data_failed = failed.clone();
    device.build_output_stream(
        config,
        move |buf: &mut [T], _| {
            // Reuse the conversion buffer. A pathological driver buffer must not panic the audio
            // thread.
            if buf.len() > 1_048_576
                || scratch
                    .try_reserve(buf.len().saturating_sub(scratch.len()))
                    .is_err()
            {
                buf.fill(T::EQUILIBRIUM);
                data_failed.store(true, Ordering::SeqCst);
                return;
            }
            scratch.resize(buf.len(), 0.0);
            render(&fill, &mut scratch, channels, &played, &data_failed);
            // Integer conversion represents [-1, 1); I24 cannot represent +1 exactly.
            let upper = f32::from_bits(1.0_f32.to_bits() - 1);
            for (sample, out) in scratch.iter().zip(buf.iter_mut()) {
                *out = T::from_sample(if sample.is_finite() {
                    sample.clamp(-1.0, upper)
                } else {
                    0.0
                });
            }
        },
        err_callback(failed.clone()),
        None,
    )
}

/// Called on the audio thread by cpal: run the mixer into `buf`, count the frames it consumed.
fn render(
    fill: &Mutex<Fill>,
    buf: &mut [f32],
    channels: usize,
    played: &AtomicU64,
    failed: &AtomicBool,
) {
    let mut guard = match fill.try_lock() {
        Ok(guard) => guard,
        Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(TryLockError::WouldBlock) => {
            // The mixer is busy (e.g. a slow decode stalled it): silence this callback rather
            // than blocking the device's deadline.
            buf.fill(0.0);
            return;
        }
    };
    if failed.load(Ordering::SeqCst)
        || catch_unwind(AssertUnwindSafe(|| (*guard)(buf, channels))).is_err()
    {
        buf.fill(0.0);
        if !failed.swap(true, Ordering::SeqCst) {
            log::error!("the audio mixer failed; playing without sound");
        }
        return;
    }
    played.fetch_add((buf.len() / channels.max(1)) as u64, Ordering::SeqCst);
}
