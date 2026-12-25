//! Step-wise export of the encoded-video formats (H.264 MP4/MOV, ProRes / DNxHR / APV /
//! Motion-JPEG MOV, MXF).
//!
//! [`Exporter::step`] fetches, encodes and muxes one batch of frames (plus the audio up to its
//! end) per call. While the calling thread encodes, muxes and mixes the audio of batch *k*, the
//! next batch *k+1* is decoded on the Rayon pool, so wall time is about
//! `max(decode, encode + audio + mux)` without changing the output bytes.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use rayon::prelude::*;
use rv_isobmff::{Brand, Mp4Writer, PcmConfig, SampleEntry, TrackConfig, WriteSample, WriterOptions};
use rv_media::SharedSource;
use rv_time::FrameRate;

use crate::audio_out::AudioOut;
use crate::mxf_out::{MxfMux, MxfSetup};
use crate::pipeline::Pipeline;
use crate::settings::{AudioCodec, BitrateMode, HardwareEncoding};
use crate::{
    AudioEncoder, EncodedPacket, EncoderFactory, EncoderFrame, ExportError, ExportSettings, Format, H264Pass, Out, PrepareAhead, Progress, Report,
    Result, Stage, VideoEncoder, audio_factories, export_range, frame_span, note_stage, take_hw_encode_decline, timed, video_factories,
};

/// Output frames per interleaved group: the video packets of these frames, then the audio up to
/// their end, form one chunk of each track. Fixed (not the batch size, which follows the core
/// count) so the file layout is the same on every machine.
pub const INTERLEAVE: i64 = 16;

/// Most bytes of decoded frames an overlapped export keeps in flight.
pub const IN_FLIGHT_BUDGET: u64 = 1 << 29;

/// One rendered picture: straight RGBA8, or for HDR exports the encoded R'G'B' floats.
type Frame = (Vec<u8>, Vec<f32>);

/// Bytes of one [`Frame`] of a `w` x `h` export (RGBA8, or three f32 per pixel for HDR).
pub(crate) fn frame_bytes(w: u32, h: u32, hdr: bool) -> u64 {
    u64::from(w).saturating_mul(u64::from(h)).saturating_mul(if hdr { 12 } else { 4 })
}

/// Frames per batch when two batches are in flight.
pub(crate) fn overlap_batch(batch: i64, frame_bytes: u64, budget: u64) -> i64 {
    let want = u64::try_from(batch.max(1)).unwrap_or(1);
    let fit = (budget / 2) / frame_bytes.max(1);
    i64::try_from(fit.min(want)).unwrap_or(1).max(1)
}

/// A batch decoded while the previous one was being encoded.
struct Ahead {
    first: i64,
    frames: Vec<Frame>,
}

/// Fetch `f..end` in parallel. `prepare` (the encoder's [`VideoEncoder::prepare_ahead`]) then
/// works on each frame, numbered from `f0` like [`EncoderFrame::index`].
fn render_batch(pipe: &Pipeline, f: i64, end: i64, prepare: Option<&PrepareAhead>, f0: i64) -> Result<Vec<Frame>> {
    (f..end)
        .into_par_iter()
        .map(|fi| {
            let frame = pipe.frame(fi)?;
            if let Some(prepare) = prepare {
                let index = u64::try_from(fi - f0).unwrap_or(u64::MAX);
                prepare(&EncoderFrame {
                    width: pipe.w,
                    height: pipe.h,
                    rgba: &frame.0,
                    hdr: None,
                    index,
                });
            }
            Ok(frame)
        })
        .collect()
}

/// What one [`Exporter::step`] did.
#[derive(Debug)]
pub enum Step {
    /// A batch was encoded; call again.
    Progress,
    /// The file is complete.
    Done(Report),
}

/// An export of an encoded-video format, advanced one batch at a time.
pub struct Exporter {
    pipe: Arc<Pipeline>,
    settings: ExportSettings,
    f0: i64,
    f1: i64,
    /// Next frame to encode.
    next: i64,
    batch: i64,
    overlap: bool,
    budget: u64,
    /// The batch starting at `next`, already decoded.
    ahead: Option<Ahead>,
    overlapped_steps: u64,
    brand: Brand,
    venc: Box<dyn VideoEncoder>,
    aenc: Option<Box<dyn AudioEncoder>>,
    audio: Option<AudioOut>,
    first_pass: bool,
    warnings: Vec<String>,
    queued: Vec<EncodedPacket>,
    /// Created after the first group was encoded (encoders may finalise their codec config then).
    mux: Option<Mp4Writer<Out>>,
    mxf: Option<MxfMux>,
    vt: usize,
    at: Option<usize>,
    t0: web_time::Instant,
}

/// Whether [`Exporter`] handles a format.
pub fn stepped(format: Format) -> bool {
    matches!(
        format,
        Format::H264
            | Format::Hevc
            | Format::Av1
            | Format::ProRes
            | Format::DnxHr
            | Format::Apv
            | Format::Mjpeg
            | Format::MxfOp1a
            | Format::MxfOpAtom
    )
}

fn make_venc(settings: &ExportSettings, w: u32, h: u32, rate: FrameRate) -> Result<(Box<dyn VideoEncoder>, Option<String>)> {
    pick_encoder(
        &video_factories()
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone(),
        settings.video_format(),
        w,
        h,
        rate,
        settings,
    )
}

/// What the report says when a software encoder runs where a hardware one was asked for.
fn software_fallback(settings: &ExportSettings, venc: &dyn VideoEncoder, declined: Option<String>) -> Option<String> {
    if venc.hardware().is_some() {
        return None;
    }
    let format = settings.video_format();
    match declined {
        Some(why) => Some(format!(
            "hardware encoding declined ({why}); the software {} encoder ran",
            format.label()
        )),
        None if format == Format::H264 && settings.hardware_encoding == HardwareEncoding::Auto => {
            Some("hardware encoding is Auto, but no hardware H.264 encoder is available here; the software encoder ran".into())
        }
        None => None,
    }
}

/// Pick the first registered factory that takes the export. A factory failure must not stop the
/// walk: the software encoder is the documented fallback for H.264, and for H.265 the next
/// hardware factory may be the only one that can take the export.
fn pick_encoder(
    factories: &[EncoderFactory],
    format: Format,
    w: u32,
    h: u32,
    rate: FrameRate,
    settings: &ExportSettings,
) -> Result<(Box<dyn VideoEncoder>, Option<String>)> {
    let _ = take_hw_encode_decline();
    let mut first_failure: Option<ExportError> = None;
    for fac in factories {
        match fac(format, w, h, rate, settings) {
            Some(Ok(enc)) => return Ok((enc, take_hw_encode_decline())),
            Some(Err(e)) if first_failure.is_none() => first_failure = Some(e),
            Some(Err(_)) | None => {}
        }
    }
    Err(first_failure.unwrap_or_else(|| crate::registry::unsupported_encoder(format)))
}

impl Exporter {
    /// Set up an export (encoder, output size, colour signalling); sets `progress.total`.
    pub fn new(source: SharedSource, settings: &ExportSettings, progress: &Progress) -> Result<Self> {
        timed(Stage::Setup, || Self::set_up(source, settings, progress))
    }

    fn set_up(source: SharedSource, settings: &ExportSettings, progress: &Progress) -> Result<Self> {
        if !stepped(settings.format) {
            return Err(ExportError::Unsupported(format!(
                "{} is not a stepped export",
                settings.format.label()
            )));
        }
        settings.validate()?;
        if settings.effects.name_overlay.enabled || settings.effects.timecode_overlay.enabled || settings.effects.image_overlay.enabled {
            return Err(ExportError::Unsupported(
                "export overlays require the editor compositor and are not available in RustVideo export".into(),
            ));
        }
        let info = source.info();
        let resolved = settings.resolve(
            info.video.as_ref().map(|v| v.width).unwrap_or(0),
            info.video.as_ref().map(|v| v.height).unwrap_or(0),
            info.frame_rate(),
            info.audio().map(|a| a.sample_rate).unwrap_or(48_000),
        );
        let mut settings = settings.clone();
        settings.bitrate_kbps = resolved.target_kbps;
        settings.max_bitrate_kbps = Some(resolved.max_kbps);
        settings.keyframe_distance = Some(resolved.keyint);
        settings.adaptive_bitrate = None;
        settings.audio.sample_rate = Some(resolved.sample_rate);
        let two_pass = settings.video_format() == Format::H264 && settings.bitrate_mode == BitrateMode::Vbr2Pass;
        settings.h264_pass = if two_pass { H264Pass::First } else { H264Pass::Single };
        let range = export_range(info.duration, &settings)?;
        let pipe = Arc::new(Pipeline::new(source.clone(), &settings)?);
        let (f0, f1) = frame_span(pipe.rate, range);
        let nframes = (f1 - f0) as u64;
        if !settings.part_of_batch {
            progress.total.store(nframes * if two_pass { 2 } else { 1 }, Ordering::Relaxed);
            progress.set_status(format!("Exporting {} frames ({})", nframes, settings.format.label()));
        }
        let (venc, declined) = make_venc(&settings, pipe.w, pipe.h, pipe.rate)?;
        log::info!("{} export: {} encoder", settings.video_format().label(), venc.hardware().unwrap_or("software"));
        let warnings: Vec<String> = software_fallback(&settings, venc.as_ref(), declined).into_iter().collect();
        for w in &warnings {
            log::warn!("{w}");
        }
        let brand = if settings.format.is_mp4_with(settings.multiplexer) {
            Brand::Mp4
        } else {
            Brand::Mov
        };
        let audio = settings
            .has_audio()
            .then(|| AudioOut::new(source.clone(), &settings, range, resolved.sample_rate))
            .transpose()?;
        let aenc: Option<Box<dyn AudioEncoder>> = match (&audio, settings.audio_codec()) {
            (Some(a), AudioCodec::Aac) => {
                let found = audio_factories()
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .find_map(|f| f(settings.format, a.sr, a.channels as u32, &settings));
                Some(found.ok_or_else(|| ExportError::Unsupported("AAC encoder not available".into()))??)
            }
            (Some(a), AudioCodec::Flac) => Some(Box::new(crate::FlacAudio::new(a.sr, a.channels as u32, &settings)?)),
            _ => None,
        };
        Ok(Self {
            pipe,
            f0,
            f1,
            next: f0,
            batch: rayon::current_num_threads().clamp(2, 16) as i64,
            overlap: true,
            budget: IN_FLIGHT_BUDGET,
            ahead: None,
            overlapped_steps: 0,
            brand,
            venc,
            aenc,
            audio,
            first_pass: two_pass,
            warnings,
            queued: Vec::new(),
            mux: None,
            mxf: None,
            vt: 0,
            at: None,
            t0: web_time::Instant::now(),
            settings,
        })
    }

    /// Frames in the export.
    pub fn frames(&self) -> u64 {
        (self.f1 - self.f0).max(0) as u64
    }

    /// Requested frames per [`Self::step`] (default: one per core).
    pub fn set_batch(&mut self, n: i64) {
        self.batch = n.max(1);
    }

    /// Render the next batch while encoding the current one.
    pub fn set_overlap(&mut self, on: bool) {
        self.overlap = on;
        if !on {
            self.ahead = None;
        }
    }

    /// Whether steps overlap rendering with encoding now.
    pub fn overlapping(&self) -> bool {
        self.overlap && !cfg!(target_arch = "wasm32") && rayon::current_num_threads() > 1
    }

    /// Steps so far that rendered the next batch alongside the encoding of the current one.
    pub fn overlapped_steps(&self) -> u64 {
        self.overlapped_steps
    }

    /// Frames decoded ahead of the encoder now.
    pub fn frames_ahead(&self) -> usize {
        self.ahead.as_ref().map_or(0, |a| a.frames.len())
    }

    fn batch_len(&self) -> i64 {
        if self.overlapping() {
            overlap_batch(self.batch, frame_bytes(self.pipe.w, self.pipe.h, false), self.budget)
        } else {
            self.batch
        }
    }

    fn sample_at_frame(&self, f: i64, sr: u32) -> i64 {
        self.pipe.rate.tick_of(f).to_units_floor(sr as i64)
    }

    fn write_audio(&mut self, planar: Option<Vec<Vec<f32>>>) -> Result<()> {
        if let Some(m) = self.mxf.as_mut() {
            return match planar {
                Some(buf) => m.write_audio(&buf),
                None => Ok(()),
            };
        }
        let (Some(at), Some(buf)) = (self.at, planar) else { return Ok(()) };
        let n = buf.first().map_or(0, Vec::len);
        if n == 0 {
            return Ok(());
        }
        let mux = self.mux.as_mut().ok_or_else(|| ExportError::Encode("internal: the container writer was not created".into()))?;
        match self.aenc.as_mut() {
            Some(a) => {
                for au in a.encode(&buf)? {
                    mux.write_sample(
                        at,
                        WriteSample {
                            data: &au,
                            duration: a.frame_size(),
                            composition_offset: 0,
                            is_sync: true,
                        },
                    )
                    .map_err(|e| ExportError::Io(e.to_string()))?;
                }
            }
            None => {
                // little-endian, like the track's `lpcm` / `sowt` description says
                let mut pcm = Vec::new();
                crate::pcm::encode(
                    crate::pcm::PcmContainer::Wav,
                    &crate::audio_out::interleave(&buf),
                    self.settings.audio.sample_format(),
                    &mut pcm,
                );
                mux.write_sample(
                    at,
                    WriteSample {
                        data: &pcm,
                        duration: n as u32,
                        composition_offset: 0,
                        is_sync: true,
                    },
                )
                .map_err(|e| ExportError::Io(e.to_string()))?;
            }
        }
        Ok(())
    }

    fn write_video(&mut self, packets: Vec<EncodedPacket>) -> Result<()> {
        if let Some(m) = self.mxf.as_mut() {
            return m.write_video(packets);
        }
        let mux = self.mux.as_mut().ok_or_else(|| ExportError::Encode("internal: the container writer was not created".into()))?;
        for p in packets {
            mux.write_sample(
                self.vt,
                WriteSample {
                    data: &p.data,
                    duration: p.duration,
                    composition_offset: p.composition_offset,
                    is_sync: p.key,
                },
            )
            .map_err(|e| ExportError::Io(e.to_string()))?;
        }
        Ok(())
    }

    /// Create the muxer and its tracks (after the first group was encoded).
    fn open_mux(&mut self) -> Result<()> {
        if self.settings.format.is_mxf() {
            let info = self.pipe.source_info();
            let start = self.pipe.rate.frame_at(info.frame_rate().tick_of(info.start_timecode.unwrap_or(0))) + self.f0;
            self.mxf = Some(MxfMux::new(MxfSetup {
                settings: &self.settings,
                name: std::path::Path::new(&info.name)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                width: self.pipe.w,
                height: self.pipe.h,
                rate: self.pipe.rate,
                audio: self.audio.as_ref().map(|a| (a.sr, a.channels)),
                timecode: (start, false),
            })?);
            return Ok(());
        }
        let file = Out::create(&self.settings)?;
        let mut opts = WriterOptions::new(self.brand);
        opts.metadata = self.settings.metadata.udta();
        let mut mux = Mp4Writer::new(file, opts).map_err(|e| ExportError::Io(e.to_string()))?;
        let mut vcfg = TrackConfig::new(self.venc.sample_entry(), self.venc.timescale());
        vcfg.media_start = self.venc.media_start();
        self.vt = mux.add_track(vcfg).map_err(|e| ExportError::Io(e.to_string()))?;
        self.at = match (&self.audio, &self.aenc) {
            (None, _) => None,
            (Some(a), Some(enc)) => {
                let mut c = TrackConfig::new(enc.sample_entry(), a.sr);
                c.media_start = Some(enc.priming() as i64);
                Some(mux.add_track(c).map_err(|e| ExportError::Io(e.to_string()))?)
            }
            (Some(a), None) => {
                let f = self.settings.audio.sample_format();
                let pcm = PcmConfig {
                    bits: f.bits() as _,
                    float: f.is_float(),
                    big_endian: false,
                    signed: true,
                    channels: a.channels as _,
                    sample_rate: a.sr as f64,
                };
                Some(mux.add_track(TrackConfig::new(SampleEntry::pcm(pcm), a.sr)).map_err(|e| ExportError::Io(e.to_string()))?)
            }
        };
        self.mux = Some(mux);
        Ok(())
    }

    /// Decode, encode and mux the next batch (or finish the file).
    pub fn step(&mut self, progress: &Progress) -> Result<Step> {
        if progress.cancel.load(Ordering::Relaxed) {
            self.ahead = None;
            return Err(ExportError::Cancelled);
        }
        if self.next < self.f1 {
            return self.step_batch(progress);
        }
        self.ahead = None;
        if self.first_pass {
            // end of the analysis pass: encode for real with its statistics
            let _ = self.venc.flush()?;
            let stats = self.venc.pass_stats().ok_or_else(|| ExportError::Encode("two-pass statistics missing".into()))?;
            self.settings.h264_pass = H264Pass::Second(stats);
            self.venc = make_venc(&self.settings, self.pipe.w, self.pipe.h, self.pipe.rate)?.0;
            self.first_pass = false;
            self.next = self.f0;
            return Ok(Step::Progress);
        }
        let finishing = web_time::Instant::now();
        let mixed = self.audio.as_mut().and_then(AudioOut::rest);
        if self.mux.is_none() && self.mxf.is_none() {
            self.open_mux()?;
        }
        let mut tail = std::mem::take(&mut self.queued);
        tail.extend(self.venc.flush()?);
        self.write_video(tail)?;
        self.write_audio(mixed)?;
        if let (Some(at), Some(a)) = (self.at, self.aenc.as_mut()) {
            let mux = self.mux.as_mut().ok_or_else(|| ExportError::Encode("internal: the container writer was not created".into()))?;
            for (au, duration) in a.flush_timed()? {
                mux.write_sample(
                    at,
                    WriteSample {
                        data: &au,
                        duration,
                        composition_offset: 0,
                        is_sync: true,
                    },
                )
                .map_err(|e| ExportError::Io(e.to_string()))?;
            }
            if let Some(entry) = a.final_sample_entry() {
                mux.set_sample_entry(at, entry).map_err(|e| ExportError::Io(e.to_string()))?;
            }
        }
        let (bytes, extra_files) = match self.mxf.take() {
            Some(m) => m.finish(&self.settings)?,
            None => {
                let mux = self.mux.take().ok_or_else(|| ExportError::Encode("internal: the container writer was not created".into()))?;
                // Upload services and progressive players need MP4 metadata before media.
                let w = if self.brand == Brand::Mp4 {
                    mux.finish_faststart()
                } else {
                    mux.finish()
                }
                .map_err(|e| ExportError::Io(e.to_string()))?;
                (w.finish(&self.settings)?, Vec::new())
            }
        };
        note_stage(Stage::Finish, finishing.elapsed());
        let secs = self.t0.elapsed().as_secs_f64();
        let nframes = self.frames();
        if !self.settings.part_of_batch {
            progress.finished.store(true, Ordering::Relaxed);
            progress.set_status(format!("Done in {secs:.1}s"));
        }
        Ok(Step::Done(Report {
            path: self.settings.path.clone(),
            frames: nframes,
            seconds: secs,
            bytes,
            render_fps: nframes as f64 / secs.max(1e-6),
            extra_files,
            encoder: Some(self.venc.hardware().unwrap_or("software").to_string()),
            warnings: std::mem::take(&mut self.warnings),
        }))
    }

    /// Encode (and mux) the batch starting at `self.next`, decoding the one after it meanwhile.
    fn step_batch(&mut self, progress: &Progress) -> Result<Step> {
        let prepare = self.venc.prepare_ahead();
        let f0 = self.f0;
        let (f, frames) = match self.ahead.take() {
            Some(a) if a.first == self.next => (a.first, a.frames),
            _ => {
                let (f, end) = (self.next, self.next.saturating_add(self.batch_len()).min(self.f1));
                let pipe = &self.pipe;
                let frames = timed(Stage::Render, || render_batch(pipe, f, end, prepare.as_ref(), f0))?;
                (f, frames)
            }
        };
        let end = f.saturating_add(i64::try_from(frames.len()).unwrap_or(0));
        if end <= f {
            return Err(ExportError::Encode("internal: an empty batch was decoded".into()));
        }
        let plan = (end < self.f1 && self.overlapping() && !progress.cancel.load(Ordering::Relaxed))
            .then(|| (end, end.saturating_add(self.batch_len()).min(self.f1)));
        let Some((a, b)) = plan else {
            self.encode_batch(f, frames)?;
            progress.done.fetch_add((end - f) as u64, Ordering::Relaxed);
            self.next = end;
            return Ok(Step::Progress);
        };
        let pipe = self.pipe.clone();
        let mut slot: Option<std::thread::Result<Result<Vec<Frame>>>> = None;
        let mut encode_done: Option<web_time::Instant> = None;
        let encoded = rayon::in_place_scope(|s| {
            s.spawn(|_| {
                slot = Some(catch_unwind(AssertUnwindSafe(|| timed(Stage::Render, || render_batch(&pipe, a, b, prepare.as_ref(), f0)))));
            });
            let r = self.encode_batch(f, frames);
            encode_done = Some(web_time::Instant::now());
            r
        });
        if let Some(t) = encode_done {
            note_stage(Stage::Wait, t.elapsed());
        }
        encoded?;
        self.overlapped_steps += 1;
        progress.done.fetch_add((end - f) as u64, Ordering::Relaxed);
        self.next = end;
        match slot {
            Some(Ok(Ok(frames))) => self.ahead = Some(Ahead { first: a, frames }),
            Some(Ok(Err(_))) | None => {}
            Some(Err(_)) => return Err(ExportError::Encode("internal error while decoding a frame".into())),
        }
        Ok(Step::Progress)
    }

    /// Encode the decoded frames `f..` (the analysis pass of a two-pass export only encodes), mux
    /// them with their audio, and drop each frame as soon as it is encoded.
    fn encode_batch(&mut self, f: i64, frames: Vec<Frame>) -> Result<()> {
        if self.first_pass {
            for (k, frame) in frames.into_iter().enumerate() {
                timed(Stage::Encode, || self.encode(std::slice::from_ref(&frame), f + k as i64))?;
            }
            return Ok(());
        }
        let end = f.saturating_add(i64::try_from(frames.len()).unwrap_or(0));
        let cuts: Vec<i64> = (f + 1..=end).filter(|&g| (g - self.f0) % INTERLEAVE == 0).collect();
        let mut mixed = Vec::with_capacity(cuts.len());
        if let Some(sr) = self.audio.as_ref().map(|a| a.sr) {
            let t = web_time::Instant::now();
            for &g in &cuts {
                let until = self.sample_at_frame(g, sr);
                mixed.push(self.audio.as_mut().and_then(|a| a.pull(until)));
            }
            note_stage(Stage::Audio, t.elapsed());
        }
        let mut mixed = mixed.into_iter();
        for (k, frame) in frames.into_iter().enumerate() {
            let fi = f + k as i64;
            let packets = timed(Stage::Encode, || self.encode(std::slice::from_ref(&frame), fi))?;
            self.queued.extend(packets);
            if cuts.contains(&(fi + 1)) {
                timed(Stage::Mux, || -> Result<()> {
                    if self.mux.is_none() && self.mxf.is_none() {
                        self.open_mux()?;
                    }
                    let packets = std::mem::take(&mut self.queued);
                    self.write_video(packets)
                })?;
                let pcm = mixed.next().flatten();
                timed(Stage::Audio, || self.write_audio(pcm))?;
            }
        }
        Ok(())
    }

    fn encode(&mut self, frames: &[(Vec<u8>, Vec<f32>)], f: i64) -> Result<Vec<EncodedPacket>> {
        let mut packets = Vec::new();
        for (k, (rgba, hdr)) in frames.iter().enumerate() {
            let fr = EncoderFrame {
                width: self.pipe.w,
                height: self.pipe.h,
                rgba,
                hdr: if hdr.is_empty() { None } else { Some(hdr.as_slice()) },
                index: (f - self.f0) as u64 + k as u64,
            };
            packets.extend(self.venc.encode(&fr)?);
        }
        Ok(packets)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1 << 20;

    fn factory(answer: fn(Format, u32, u32, FrameRate, &ExportSettings) -> Option<Result<Box<dyn VideoEncoder>>>) -> EncoderFactory {
        answer
    }

    fn never(_: Format, _: u32, _: u32, _: FrameRate, _: &ExportSettings) -> Option<Result<Box<dyn VideoEncoder>>> {
        None
    }

    fn fails(_: Format, _: u32, _: u32, _: FrameRate, _: &ExportSettings) -> Option<Result<Box<dyn VideoEncoder>>> {
        Some(Err(ExportError::Unsupported("the driver said no".into())))
    }

    fn fails_other(_: Format, _: u32, _: u32, _: FrameRate, _: &ExportSettings) -> Option<Result<Box<dyn VideoEncoder>>> {
        Some(Err(ExportError::Unsupported("the other driver said no".into())))
    }

    fn takes(_: Format, _: u32, _: u32, _: FrameRate, _: &ExportSettings) -> Option<Result<Box<dyn VideoEncoder>>> {
        Some(Ok(Box::new(Dummy(None))))
    }

    fn takes_in_hardware(_: Format, _: u32, _: u32, _: FrameRate, _: &ExportSettings) -> Option<Result<Box<dyn VideoEncoder>>> {
        Some(Ok(Box::new(Dummy(Some("NVENC")))))
    }

    fn declines(_: Format, _: u32, _: u32, _: FrameRate, _: &ExportSettings) -> Option<Result<Box<dyn VideoEncoder>>> {
        crate::note_hw_encode_declined_by("NVENC", "two-pass VBR");
        None
    }

    struct Dummy(Option<&'static str>);

    impl VideoEncoder for Dummy {
        fn sample_entry(&self) -> SampleEntry {
            SampleEntry::avc(rv_isobmff::AvcConfig::default(), 0, 0)
        }
        fn timescale(&self) -> u32 {
            1
        }
        fn encode(&mut self, _frame: &EncoderFrame) -> Result<Vec<EncodedPacket>> {
            Ok(Vec::new())
        }
        fn flush(&mut self) -> Result<Vec<EncodedPacket>> {
            Ok(Vec::new())
        }
        fn hardware(&self) -> Option<&'static str> {
            self.0
        }
    }

    fn taken(r: Result<(Box<dyn VideoEncoder>, Option<String>)>) -> (Box<dyn VideoEncoder>, Option<String>) {
        match r {
            Ok(t) => t,
            Err(e) => panic!("the walk took no encoder: {e}"),
        }
    }

    fn error_of(r: Result<(Box<dyn VideoEncoder>, Option<String>)>) -> ExportError {
        match r {
            Ok(_) => panic!("the walk took an encoder"),
            Err(e) => e,
        }
    }

    #[test]
    fn a_failing_factory_does_not_stop_the_walk() {
        let s = ExportSettings {
            format: Format::Hevc,
            ..Default::default()
        };
        let taken = pick_encoder(&[factory(fails), factory(takes)], Format::Hevc, 64, 64, FrameRate::FPS_24, &s);
        assert!(taken.is_ok(), "the second factory takes it");
    }

    #[test]
    fn the_first_failure_is_reported_when_nothing_takes_the_export() {
        let s = ExportSettings {
            format: Format::Hevc,
            ..Default::default()
        };
        let e = error_of(pick_encoder(
            &[factory(fails), factory(fails_other)],
            Format::Hevc,
            64,
            64,
            FrameRate::FPS_24,
            &s,
        ));
        assert!(e.to_string().contains("the driver said no"), "{e}");
        assert!(!e.to_string().contains("the other driver said no"), "{e}");
        let e = error_of(pick_encoder(
            &[factory(never), factory(never)],
            Format::Hevc,
            64,
            64,
            FrameRate::FPS_24,
            &s,
        ));
        assert!(e.to_string().contains("encoder not available yet"), "{e}");
    }

    #[test]
    fn a_hardware_encoder_that_declines_is_reported_with_its_reason() {
        let auto = ExportSettings {
            format: Format::H264,
            hardware_encoding: HardwareEncoding::Auto,
            ..Default::default()
        };
        let (venc, declined) = taken(pick_encoder(
            &[factory(declines), factory(takes)],
            Format::H264,
            64,
            64,
            FrameRate::FPS_24,
            &auto,
        ));
        assert_eq!(venc.hardware(), None);
        assert_eq!(declined.as_deref(), Some("NVENC: two-pass VBR"));
        let warning = software_fallback(&auto, venc.as_ref(), declined);
        assert_eq!(
            warning.as_deref(),
            Some("hardware encoding declined (NVENC: two-pass VBR); the software H.264 encoder ran")
        );
        let (venc, declined) = taken(pick_encoder(&[factory(takes)], Format::H264, 64, 64, FrameRate::FPS_24, &auto));
        assert_eq!(declined, None);
        let warning = software_fallback(&auto, venc.as_ref(), declined);
        assert_eq!(
            warning.as_deref(),
            Some("hardware encoding is Auto, but no hardware H.264 encoder is available here; the software encoder ran")
        );
    }

    #[test]
    fn no_warning_when_hardware_runs_or_was_not_asked_for() {
        let auto = ExportSettings {
            format: Format::H264,
            hardware_encoding: HardwareEncoding::Auto,
            ..Default::default()
        };
        let (venc, declined) = taken(pick_encoder(
            &[factory(takes_in_hardware), factory(takes)],
            Format::H264,
            64,
            64,
            FrameRate::FPS_24,
            &auto,
        ));
        assert_eq!(venc.hardware(), Some("NVENC"));
        assert_eq!(software_fallback(&auto, venc.as_ref(), declined), None);
        let (venc, _) = taken(pick_encoder(&[factory(takes)], Format::H264, 64, 64, FrameRate::FPS_24, &auto));
        let off = ExportSettings {
            format: Format::H264,
            ..Default::default()
        };
        let prores = ExportSettings {
            format: Format::ProRes,
            hardware_encoding: HardwareEncoding::Auto,
            ..Default::default()
        };
        assert_eq!(software_fallback(&off, venc.as_ref(), None), None);
        assert_eq!(software_fallback(&prores, venc.as_ref(), None), None);
    }

    #[test]
    fn frame_bytes_by_format() {
        assert_eq!(frame_bytes(1920, 1080, false), 1920 * 1080 * 4);
        assert_eq!(frame_bytes(3840, 2160, true), 3840 * 2160 * 12);
        assert_eq!(frame_bytes(u32::MAX, u32::MAX, true), u64::MAX);
        assert_eq!(frame_bytes(0, 1080, false), 0);
    }

    #[test]
    fn the_overlap_batch_fits_the_memory_budget() {
        let budget = IN_FLIGHT_BUDGET;
        assert_eq!(overlap_batch(16, frame_bytes(1920, 1080, false), budget), 16);
        assert_eq!(overlap_batch(16, frame_bytes(3840, 2160, false), budget), 8);
        let hdr4k = frame_bytes(3840, 2160, true);
        let n = overlap_batch(16, hdr4k, budget);
        assert_eq!(n, 2);
        assert!(2 * n as u64 * hdr4k <= budget);
        assert_eq!(overlap_batch(16, frame_bytes(7680, 4320, true), budget), 1);
        assert_eq!(overlap_batch(1, 4, budget), 1);
        assert_eq!(overlap_batch(0, 4, budget), 1);
        assert_eq!(overlap_batch(-3, 4, budget), 1);
        assert_eq!(overlap_batch(8, 0, budget), 8);
        assert_eq!(overlap_batch(8, u64::MAX, budget), 1);
        assert_eq!(overlap_batch(8, 100 * MIB, 0), 1);
    }
}
