//! RustVideo demo — walks the extracted decode/playback core from file to screen.
//!
//!   cargo run -- <media-file> [seconds-to-decode]          probe / seek / sequential decode
//!   cargo run -- --play <media-file> [seconds]             headless playback (simulated clock)
//!   cargo run -- --view <media-file>                       window playback (minifb)
//!   cargo run -- --snapshot <media-file> <out.png> [at]    render one frame to PNG
//!   cargo run -- --export <in> <out> [options]             encode and mux to a media file
//!
//! All modes open a media file through the codec hub. `--play` drives the headless
//! [`rv_playback::Player`] with a simulated audio clock; `--view` shows frames in a real window
//! via [`rv_render::PresentedWindow`]; `--snapshot` renders one frame to a PNG for headless use;
//! `--export` encodes and muxes the source's video and audio with [`rv_export`].

use std::env;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use rv_audio::MediaAudio;
use rv_codecs::gop_stats;
use rv_export::{AudioCodec, ExportSettings, Format, Multiplexer, Progress as ExportProgress, TimeRange, find_builtin};
use rv_frame::VideoFrame;
use rv_gpu::GpuWindow;
use rv_media::{FrameRequest, MediaInfo, SharedSource};
use rv_playback::{ClockSource, Player, SampleClock, TickOutcome};
use rv_render::{RgbaImage, save_png, window::keys};
use rv_sdk::{PlaybackSession, Sdk, SessionState};
use rv_time::{FrameRate, Tick};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(first) = args.first() else {
        usage();
        std::process::exit(2);
    };
    let (mode, path, rest): (Mode, &str, &[String]) = match first.as_str() {
        "--play" => {
            let (audio, idx) = if args.get(1).map(String::as_str) == Some("--audio") {
                (true, 2)
            } else {
                (false, 1)
            };
            match args.get(idx) {
                Some(p) => (Mode::Play { audio }, p.as_str(), &args[idx + 1..]),
                None => {
                    usage();
                    std::process::exit(2);
                }
            }
        }
        "--view" => match args.get(1) {
            Some(p) => (Mode::View, p.as_str(), &args[2..]),
            None => {
                usage();
                std::process::exit(2);
            }
        },
        "--snapshot" => match (args.get(1), args.get(2)) {
            (Some(p), Some(_)) => (Mode::Snapshot, p.as_str(), &args[2..]),
            _ => {
                usage();
                std::process::exit(2);
            }
        },
        "--export" => match (args.get(1), args.get(2)) {
            (Some(p), Some(_)) => (Mode::Export, p.as_str(), &args[3..]),
            _ => {
                usage();
                std::process::exit(2);
            }
        },
        other => (Mode::Probe, other, &args[1..]),
    };

    println!("RustVideo — standalone video decode/playback core\n");

    let sdk = Sdk::new();
    println!("hardware video decode: {:?}", sdk.hardware_availability());
    let media = match sdk.open_path(path) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("failed to open {path}: {e}");
            std::process::exit(1);
        }
    };
    let source: SharedSource = media.source();
    print_info(&source);

    match mode {
        Mode::Probe => run_probe(
            source,
            rest.first().and_then(|s| s.parse().ok()).unwrap_or(1.0),
        ),
        Mode::Play { audio } => run_playback(
            source,
            rest.first().and_then(|s| s.parse().ok()).unwrap_or(1.0),
            audio,
        ),
        Mode::View => run_view(
            sdk.create_playback(&media),
            media.info().clone(),
            rest.first().and_then(|s| s.parse().ok()),
        ),
        Mode::Snapshot => {
            let out = rest.first().map(String::as_str).unwrap_or("snapshot.png");
            let at = rest.get(1).and_then(|s| s.parse().ok()).unwrap_or(0.0);
            run_snapshot(source, out, at);
        }
        Mode::Export => run_export(&sdk, &media, args[2].as_str(), rest),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Probe,
    Play { audio: bool },
    View,
    Snapshot,
    Export,
}

fn usage() {
    eprintln!(
        "usage: rustvideo <media-file> [seconds]                    probe / seek / sequential decode"
    );
    eprintln!(
        "       rustvideo --play [--audio] <media-file> [seconds]   headless playback (--audio: sound card clock)"
    );
    eprintln!(
        "       rustvideo --view <media-file> [seconds]             window playback, real audio (Esc quits, Space pauses, arrows seek)"
    );
    eprintln!("       rustvideo --snapshot <media-file> <out.png> [at]    render one frame to PNG");
    eprintln!("       rustvideo --export <in> <out> [options]            encode and mux video/audio");
    eprintln!("         --format <name>    h264|prores|dnxhr|apv|mjpeg|wav|aiff|aac|mp3|flac|gif|png|...");
    eprintln!("         --preset <name>    built-in export preset");
    eprintln!("         --width N --height N --fps NUM/DEN --crf N --bitrate KBPS --quality 1..100");
    eprintln!("         --start S --duration S --no-audio --audio-codec aac|pcm|flac --mov --threads N");
}

fn print_info(source: &SharedSource) {
    let info = source.info();
    println!("file      : {}", info.name);
    println!("container : {}", info.container);
    println!("kind      : {:?}", info.kind);
    println!("duration  : {:.3} s", info.duration.seconds());
    if let Some(v) = &info.video {
        println!(
            "video     : {}x{}  {}  {}  {:?}",
            v.width, v.height, v.codec, v.pixel_format, v.frame_rate
        );
    } else {
        println!("video     : (none)");
    }
    for a in &info.audio_streams {
        println!(
            "audio     : {} Hz, {} ch, {}",
            a.sample_rate, a.channels, a.codec
        );
    }
    println!();
}

/// Probe mode: random-access seeks plus a linear decode run (the original demo).
fn run_probe(source: SharedSource, seconds: f64) {
    let info = source.info();
    let duration = info.duration.seconds();
    println!("-- random access (GOP-aware seek) --");
    for frac in [0.0, 0.25, 0.5, 0.75] {
        let t = Tick::from_seconds_f64(duration * frac);
        match source.video_frame(FrameRequest::full(t)) {
            Ok(f) => describe("seek", t, &f),
            Err(e) => eprintln!("  seek {frac:.0}% failed: {e}"),
        }
    }
    let s = gop_stats();
    println!(
        "  stats: hits={} misses={} seeks={} decoded={} frames={}\n",
        s.hits, s.misses, s.seeks, s.decoded, s.frames
    );

    let Some(v) = info.video.as_ref() else {
        println!("no video stream; nothing to decode");
        return;
    };
    let fps = v.frame_rate.as_f64();
    let frames = (seconds * fps).round().max(1.0) as i64;
    println!("-- sequential decode ({frames} frames @ {fps:.3} fps) --");
    let before = gop_stats();
    let start = Instant::now();
    let mut decoded = 0i64;
    for i in 0..frames {
        let t = v.frame_rate.tick_of(i);
        match source.video_frame(FrameRequest::full(t)) {
            Ok(f) => {
                decoded += 1;
                if i == 0 {
                    describe("first", t, &f);
                }
            }
            Err(e) => {
                eprintln!("  frame {i} failed: {e}");
                break;
            }
        }
    }
    let elapsed = start.elapsed().as_secs_f64();
    let after = gop_stats();
    println!(
        "  decoded    : {decoded} frames in {elapsed:.3} s ({:.1} fps)",
        decoded as f64 / elapsed.max(1e-9)
    );
    println!(
        "  cache hits : {}  misses: {}",
        after.hits - before.hits,
        after.misses - before.misses
    );
    println!(
        "  seeks      : {}  samples decoded: {}",
        after.seeks - before.seeks,
        after.decoded - before.decoded
    );
    if after.skipped > before.skipped {
        println!(
            "  skipped    : {} non-reference pictures",
            after.skipped - before.skipped
        );
    }
}

/// Playback mode: drive the headless player with a simulated (or, with `--audio`, a real sound
/// card) audio clock. Wall time advances in fixed 1/fps steps; after preroll the clock drives the
/// playhead, demonstrating that video follows audio. Prints the transport lifecycle and the
/// prefetch scheduler's stats.
fn run_playback(source: SharedSource, seconds: f64, use_audio: bool) {
    let has_video = source.info().has_video();
    let has_audio = !source.info().audio_streams.is_empty();
    if !has_video {
        println!("no video stream; nothing to play");
        return;
    }
    let fps = source.info().frame_rate().as_f64();
    let mut player = Player::new(source.clone(), 4, 256 << 20);
    let mut audio_stats: Option<std::sync::Arc<rv_audio::AudioStats>> = None;
    // `--audio`: use the real sound card as the clock when the media has sound and a device
    // opens; otherwise fall back to the simulated sample clock / wall time.
    if use_audio {
        if !has_audio {
            println!("audio: the media has no audio stream; using the simulated clock");
        } else {
            match MediaAudio::new(source.clone()) {
                Ok(ma) => {
                    println!(
                        "audio: device {} Hz, {} ch",
                        ma.output().sample_rate(),
                        ma.output().channels()
                    );
                    audio_stats = Some(ma.stats().clone());
                    player.attach_audio(Box::new(ma));
                }
                Err(e) => println!("audio: no output device ({e}); using the simulated clock"),
            }
        }
    }
    let audio_attached = player.has_audio_output();
    player.play(Tick::ZERO, 1.0, has_audio && !audio_attached);

    // Simulated audio device: after preroll it advances by one frame's worth of samples per tick,
    // so the playhead is driven by samples rather than wall time. Ignored when a real device is
    // attached and running.
    let mut audio = SampleClock::new(48_000);
    let step = 1.0 / fps;
    let mut now = 0.0f64;
    let mut preroll_ticks = 0;
    let mut shown = 0;
    let mut audio_clock_used = false;
    let limit = seconds.max(step);

    println!(
        "-- playback ({}, {fps:.3} fps) --",
        if audio_attached {
            "audio device clock"
        } else {
            "simulated audio clock"
        }
    );
    loop {
        let outcome = player.tick(now, Some(&audio));
        match outcome {
            TickOutcome::Preroll => {
                // Let the scheduler fetch the gate frames in the background, then open the gate.
                preroll_ticks += 1;
                std::thread::sleep(Duration::from_secs_f64(step));
                if preroll_ticks >= 2 {
                    player.preroll_gate_ready();
                }
            }
            TickOutcome::Playing => {
                if player.clock().audio_clock {
                    audio_clock_used = true;
                }
                if !audio_attached && audio.played_frames().is_some() && has_audio {
                    audio.advance((48_000.0 * step) as u64);
                }
                let head = player.clock().shown_playhead().seconds();
                if shown < 6 || shown % 10 == 0 {
                    // Give the workers a moment to land the frame due now before sampling it.
                    std::thread::sleep(Duration::from_secs_f64(step));
                    let f = player.current_frame();
                    let hash = f.as_ref().map(|f| frame_hash(f)).unwrap_or(0);
                    println!(
                        "  frame {shown:>4}  head={head:>7.3}s  hash={hash:016x}  cache={:?}",
                        player.scheduler().cache_usage()
                    );
                }
                shown += 1;
                if head >= limit {
                    break;
                }
                std::thread::sleep(Duration::from_secs_f64(step));
            }
            TickOutcome::Stopped => break,
        }
        now += step;
        if now > limit + 2.0 {
            break;
        }
    }
    player.stop();
    // Let in-flight jobs settle before reading the counters.
    std::thread::sleep(Duration::from_millis(50));
    let (jobs, failed, cancelled, prefetch, hits, misses) = player.scheduler().stats();
    println!(
        "  lifecycle : preroll={preroll_ticks} ticks, shown={shown} frames, audio_clock_used={audio_clock_used} (attached={audio_attached})"
    );
    if let Some(st) = &audio_stats {
        println!(
            "  audio     : callbacks={} underruns={} missingFrames={}",
            st.callbacks.load(Ordering::Relaxed),
            st.underruns.load(Ordering::Relaxed),
            st.missing_frames.load(Ordering::Relaxed)
        );
    }
    println!(
        "  scheduler : jobs={jobs} hits={hits} misses={misses} prefetch={prefetch} cancelled={cancelled} failed={failed}"
    );
}

/// Window playback: drive the host-facing SDK session and present returned frames through
/// `rv_gpu::GpuWindow`. Esc quits, Space pauses/resumes, arrows seek ±1 s, R restarts.
/// An optional `seconds` auto-closes the window after that much playback (useful for scripts).
fn run_view(mut playback: PlaybackSession, info: MediaInfo, seconds: Option<f64>) {
    let Some(v) = info.video.as_ref() else {
        eprintln!("no video stream; nothing to view");
        playback.close_and_wait();
        return;
    };
    let (vw, vh) = (v.width.max(1) as usize, v.height.max(1) as usize);
    // Initial window: the video size, but no bigger than 1280x720 (resizable afterwards).
    let fit = (1280.0 / vw as f64).min(720.0 / vh as f64).min(1.0);
    let (ww, wh) = (
        ((vw as f64 * fit).round() as usize).max(1),
        ((vh as f64 * fit).round() as usize).max(1),
    );
    let mut window = match GpuWindow::new("RustVideo", ww, wh) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("cannot open window: {e}");
            return;
        }
    };
    println!("GPU adapter: {}", window.adapter_name());

    // Real sound card output when the media has sound and a device opens; else wall clock.
    let audio_note = if info.has_audio() {
        match playback.enable_default_audio() {
            Ok(audio) => format!(
                "audio device {} Hz, {} ch",
                audio.sample_rate, audio.channels
            ),
            Err(e) => format!("no audio device ({e}); silent"),
        }
    } else {
        "no audio stream".into()
    };
    let start = Instant::now();
    if let Err(e) = playback.play_from(Tick::ZERO, 1.0) {
        eprintln!("cannot start playback: {e}");
        playback.close_and_wait();
        return;
    }

    println!(
        "-- window playback (Esc quit · Space pause/resume · Left/Right seek 1s · R restart) · {audio_note} --"
    );
    let mut draws: u64 = 0;
    let mut last_title = 0u32;
    let mut audio_clock_used = false;
    loop {
        if !window.is_open() || window.is_key_pressed(keys::Escape) {
            break;
        }
        let now = start.elapsed().as_secs_f64();
        if seconds.is_some_and(|limit| now >= limit) {
            break;
        }

        if window.is_key_pressed(keys::Space) {
            if playback.is_playing() {
                if let Err(e) = playback.pause() {
                    eprintln!("pause failed: {e}");
                }
            } else {
                let result = if playback.state() == SessionState::Paused {
                    playback.resume()
                } else {
                    playback.play()
                };
                if let Err(e) = result {
                    eprintln!("resume failed: {e}");
                }
            }
        }
        if window.is_key_pressed(keys::Left) {
            let t = (playback.position() - Tick::from_seconds_f64(1.0)).max(Tick::ZERO);
            if let Err(e) = playback.seek(t) {
                eprintln!("seek failed: {e}");
            }
        }
        if window.is_key_pressed(keys::Right) {
            let t = (playback.position() + Tick::from_seconds_f64(1.0)).min(info.duration);
            if let Err(e) = playback.seek(t) {
                eprintln!("seek failed: {e}");
            }
        }
        if window.is_key_pressed(keys::R) {
            if let Err(e) = playback.play_from(Tick::ZERO, 1.0) {
                eprintln!("restart failed: {e}");
            }
        }

        let update = match playback.tick() {
            Ok(update) => update,
            Err(e) => {
                eprintln!("playback tick failed: {e}");
                break;
            }
        };
        audio_clock_used |= update.audio_clock_used;
        if update.outcome != TickOutcome::Preroll
            && let Some(frame) = update.frame
        {
            if window.show_frame(&frame).is_err() {
                break;
            }
            if update.state == SessionState::Playing {
                draws += 1;
            }
        }

        if draws % 30 == 0 && now - f64::from(last_title) > 0.2 {
            last_title = now as u32;
            let head = playback.position().seconds();
            let state = if playback.is_playing() {
                ""
            } else {
                " · paused"
            };
            window.set_title(&format!(
                "RustVideo — {head:.2}s / {:.2}s{state}",
                info.duration.seconds()
            ));
        }
        std::thread::sleep(Duration::from_millis(8));
    }
    let (jobs, failed, cancelled, prefetch, hits, misses) =
        playback.scheduler_stats().unwrap_or_default();
    playback.close_and_wait();
    println!(
        "  draws={draws}  jobs={jobs} hits={hits} misses={misses} prefetch={prefetch} cancelled={cancelled} failed={failed}  audio_clock_used={audio_clock_used}"
    );
}

/// Render one decoded frame at `at` seconds to a PNG (headless verification of the renderer).
fn run_snapshot(source: SharedSource, out: &str, at: f64) {
    let t = source.info().frame_rate().snap(Tick::from_seconds_f64(at));
    match source.video_frame(FrameRequest::full(t)) {
        Ok(f) => {
            let img = RgbaImage::from_frame(&f);
            match save_png(out, &img) {
                Ok(()) => println!("snapshot: {out}  ({}x{}, t={at:.3}s)", img.w, img.h),
                Err(e) => eprintln!("cannot write {out}: {e}"),
            }
        }
        Err(e) => eprintln!("decode failed at {at:.3}s: {e}"),
    }
}

fn describe(tag: &str, t: Tick, f: &VideoFrame) {
    println!(
        "  {tag:<6} t={:>8.3}s  {}x{}  hash={:016x}",
        t.seconds(),
        f.width,
        f.height,
        frame_hash(f)
    );
}

fn frame_hash(f: &VideoFrame) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in f.to_rgba8().iter().step_by(97) {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Encode and mux `media` to `out`, driven by the SDK's export API.
fn run_export(sdk: &Sdk, media: &rv_sdk::MediaHandle, out: &str, opts: &[String]) {
    let mut settings = ExportSettings {
        path: out.into(),
        ..Default::default()
    };
    let mut start_s: Option<f64> = None;
    let mut duration_s: Option<f64> = None;
    let mut i = 0;
    while i < opts.len() {
        let key = opts[i].as_str();
        let value = |i: &mut usize| -> Option<&str> {
            *i += 1;
            opts.get(*i).map(String::as_str)
        };
        match key {
            "--format" => match value(&mut i).and_then(Format::from_name) {
                Some(f) => settings.format = f,
                None => {
                    eprintln!("unknown export format: {:?}", opts.get(i).map(String::as_str));
                    std::process::exit(2);
                }
            },
            "--preset" => match value(&mut i).and_then(find_builtin) {
                Some(p) => {
                    settings = p.settings;
                    settings.path = out.into();
                }
                None => {
                    eprintln!("unknown export preset");
                    std::process::exit(2);
                }
            },
            "--width" => {
                let h = settings.frame_size.map_or(0, |(_, h)| h);
                settings.frame_size = Some((parse_or_exit(value(&mut i), key), h));
            }
            "--height" => {
                let w = settings.frame_size.map_or(0, |(w, _)| w);
                settings.frame_size = Some((w, parse_or_exit(value(&mut i), key)));
            }
            "--fps" => settings.frame_rate = value(&mut i).and_then(parse_rate),
            "--crf" => settings.crf = parse_or_exit(value(&mut i), key),
            "--bitrate" => settings.bitrate_kbps = parse_or_exit(value(&mut i), key),
            "--quality" => settings.quality = parse_or_exit(value(&mut i), key),
            "--start" => start_s = Some(parse_or_exit::<f64>(value(&mut i), key)),
            "--duration" => duration_s = Some(parse_or_exit::<f64>(value(&mut i), key)),
            "--audio-codec" => {
                settings.audio.codec = match value(&mut i) {
                    Some("aac") => AudioCodec::Aac,
                    Some("pcm") => AudioCodec::Pcm,
                    Some("flac") => AudioCodec::Flac,
                    Some("mp3") => AudioCodec::Mp3,
                    _ => {
                        eprintln!("unknown audio codec (expected aac|pcm|flac|mp3)");
                        std::process::exit(2);
                    }
                };
            }
            "--no-audio" => settings.include_audio = false,
            "--mov" => settings.multiplexer = Multiplexer::Mov,
            "--threads" => settings.max_threads = parse_or_exit(value(&mut i), key),
            other => {
                eprintln!("unknown export option: {other}");
                usage();
                std::process::exit(2);
            }
        }
        i += 1;
    }
    if let Some((0, _)) | Some((_, 0)) = settings.frame_size {
        settings.frame_size = None;
    }
    if let (Some(a), Some(d)) = (start_s, duration_s) {
        settings.range = Some(TimeRange::new(Tick::from_seconds_f64(a), Tick::from_seconds_f64(d)));
    } else if let Some(d) = duration_s {
        settings.range = Some(TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(d)));
    }
    // Infer the container/codec from the output extension when --format is not given.
    if !opts.iter().any(|o| o == "--format" || o == "--preset") {
        let ext = std::path::Path::new(out)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        if let Some(f) = Format::from_name(ext) {
            settings.format = f;
        }
    }
    let progress = std::sync::Arc::new(ExportProgress::default());
    println!(
        "-- export: {} -> {} ({:?}, {}x{}, audio={}) --",
        media.info().name,
        out,
        settings.format,
        settings.frame_size.map_or(0, |(w, _)| w),
        settings.frame_size.map_or(0, |(_, h)| h),
        settings.has_audio()
    );
    match sdk.export_with_progress(media, &settings, &progress) {
        Ok(report) => println!(
            "  done: {} frames in {:.2}s, {} bytes ({:.1} fps), encoder={:?}, warnings={:?}",
            report.frames, report.seconds, report.bytes, report.render_fps, report.encoder, report.warnings
        ),
        Err(e) => {
            eprintln!("export failed: {e}");
            std::process::exit(1);
        }
    }
}

fn parse_or_exit<T: std::str::FromStr>(s: Option<&str>, flag: &str) -> T {
    match s.and_then(|v| v.parse().ok()) {
        Some(v) => v,
        None => {
            eprintln!("invalid value for {flag}");
            std::process::exit(2);
        }
    }
}

fn parse_rate(s: &str) -> Option<FrameRate> {
    let (n, d) = s.split_once('/').unwrap_or((s, "1"));
    Some(FrameRate::new(n.parse::<i64>().ok()?, d.parse::<i64>().ok()?))
}
