//! MP3: the source mix alone, encoded at a constant bit rate into a plain `.mp3` stream.

use std::io::Write;
use std::sync::atomic::Ordering;

use rv_media::SharedSource;
use rv_time::TimeRange;

use crate::audio_out::AudioOut;
use crate::{ExportError, ExportSettings, Out, Progress, Result};

pub(crate) fn export(source: &SharedSource, settings: &ExportSettings, range: TimeRange, progress: &Progress) -> Result<(u64, u64)> {
    let cancelled = || progress.cancel.load(Ordering::Relaxed);
    let src_sr = source.info().audio().map(|a| a.sample_rate).unwrap_or(48_000);
    let (rate, channels, kbps) = settings.mp3_stream(src_sr);
    let mut s = settings.clone();
    s.audio.sample_rate = Some(rate);
    s.audio.channels = channels;
    let mut a = AudioOut::new(source.clone(), &s, range, rate)?;
    let cfg = craft_audio::mp3::Config::cbr(a.sr, a.channels, kbps);
    let mut enc = craft_audio::mp3::Encoder::new(cfg).map_err(|e| ExportError::Encode(e.to_string()))?;
    let frames = a.remaining();
    let chunk = i64::from(a.sr.max(1));
    if !settings.part_of_batch {
        progress.total.store(frames.div_ceil(chunk as u64).max(1), Ordering::Relaxed);
        progress.set_status(format!("Exporting audio ({})", settings.format.label()));
    }
    let io = |e: std::io::Error| ExportError::Io(e.to_string());
    let mut out = Out::create(settings)?;
    while let Some(planar) = a.pull(a.out.saturating_add(chunk)) {
        if cancelled() {
            return Err(ExportError::Cancelled);
        }
        let refs: Vec<&[f32]> = planar.iter().map(Vec::as_slice).collect();
        out.write_all(&enc.encode(&refs)).map_err(io)?;
        if !settings.part_of_batch {
            progress.done.fetch_add(1, Ordering::Relaxed);
        }
    }
    out.write_all(&enc.flush()).map_err(io)?;
    let n = out.finish(settings)?;
    if settings.part_of_batch {
        progress.done.store(1, Ordering::Relaxed);
    }
    Ok((n, frames))
}
