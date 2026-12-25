# RustVideo

English | [简体中文](README.zh-CN.md) | [繁體中文](README.zh-TW.md) | [日本語](README.ja.md) | [한국어](README.ko.md)

RustVideo is a **self-contained Rust video core library** with built-in video decoding and playback plus **video encoding, audio encoding, and audio/video container muxing and export**. It contains no editor project model, timeline compositing, or UI framework, so it can be embedded directly into any host application as an SDK or driven from the command line for probing, playback, snapshots, and transcoding/export.

- **Decoding**: MP4/MOV, MKV/WebM, AVI, MPEG-TS/PS, MXF, Ogg, Y4M, still image sequences, and WAV/AIFF/FLAC/MP3/AAC
- **Codecs**: H.264, HEVC, VP9, AV1, VP8, MPEG-2, ProRes, DNxHD/DNxHR, APV, Motion-JPEG; AAC, AC-3, Opus, FLAC, MP3, PCM
- **Playback**: GOP-aware random access and prefetch scheduling, audio-clock-driven playhead, device loss/stall fallback, Windows Media Foundation / DXVA hardware decoding with software fallback
- **Export**: H.264 / ProRes / DNxHR / APV / MJPEG video encoders, AAC / FLAC / MP3 / PCM audio encoders, MP4 / MOV / MXF / WAV / AIFF / M4A / ADTS / GIF / image sequence muxing, overlapped parallel decoding and encoding, progress/cancellation, and H.264 two-pass VBR

## Crates

| Crate | Responsibility |
|-------|----------------|
| `crates/codecs` | Container and codec hub: openers, decoder registry, GOP-aware seeking, hardware decode hybrid, audio decoding |
| `crates/media` | `MediaSource` / `FrameRequest` abstraction, frame cache, generators, still images, WAV reading |
| `crates/frame` | `VideoFrame` / `AudioBuffer` pixel and sample containers with explicit color metadata |
| `crates/color` | Color spaces, transfer functions, HDR metadata, LUTs and transforms |
| `crates/time` | Re-export of `craft_timeline::time`: exact integer ticks (`254_016_000_000`/s) |
| `crates/bitstream` | Bit reading/writing primitives |
| `crates/isobmff` | ISO BMFF (MP4) / QuickTime (MOV) demuxing and muxing |
| `crates/matroska` | Matroska (MKV) / WebM demuxing and muxing |
| `crates/dng` | DNG / CinemaDNG camera RAW decoder |
| `crates/playback` | Headless playback engine: prioritized prefetch scheduling, audio-clock playhead, rolling anchors and fallback |
| `crates/render` | CPU rendering: RGBA8 conversion, bilinear scaling, letterboxing, minifb window, PNG snapshots |
| `crates/gpu` | wgpu presenter: RGBA texture upload, WGSL sampling shader, native window output |
| `crates/audio` | cpal audio output, `played_frames` master clock, read-ahead ring mixer thread, `MediaAudio` |
| `crates/platform` | OS hardware decoding: Windows Media Foundation MFT + D3D11/DXVA with automatic software fallback |
| `crates/export` | Video/audio encoding and muxing: parallel decode → encode → interleaved mux, progress, ETA, cancellation, presets, encoder registry |
| `crates/sdk` | Unified host API: platform init, media opening, playback control, export, session lifecycle |
| `crates/testkit` | Test fixtures (development only) |

The H.264 / HEVC / VP9 / AV1 / ProRes / DNxHR / APV / AAC / FLAC / MP3 codecs and the MP4 / MKV / AVI / MPEG-TS / MXF / Ogg containers come from a pinned revision `33be356` of [`storytold/craft-libs`](https://github.com/storytold/craft-libs), so shared types such as `CodecParams` and `ByteSource` are consistent throughout.

## Building and Testing

Requires Rust 1.95+ (edition 2024). With a local offline dependency cache you can build offline; a fresh checkout needs access to the Cargo registry / git to fetch dependencies.

```sh
cargo build --workspace --offline          # build all crates
cargo test --workspace --offline -- --test-threads=1   # run all tests
cargo run -q -p rustvideo-demo --offline -- <media-file> [seconds-to-decode]
```

> **Test note**: use `--test-threads=1`. A known issue in the upstream test suite causes `rv-matroska` oracle tests to generate fixtures in a shared directory and race when run in parallel (`cues_at_front`, `vorbis_lacing_preserves_pts_with_mismatched_duration`); those tests require `ffmpeg`/`ffprobe` on `PATH` and skip automatically otherwise. On Windows, the first Media Foundation initialization is slow, so the SDK lifecycle test reserves a 10-second cold-start window.

## CLI Demo

`rustvideo-demo` covers the full chain from a file to the screen and on to encoded export.

### 1. Probe / random access / sequential decode (default mode)

```sh
cargo run -q -p rustvideo-demo --offline -- sample-av.mp4 1.0
```

Prints `MediaInfo`, performs GOP-aware seeks at 0/25/50/75%, then sequentially decodes a number of frames and reports cache hits and decode speed. If you have no media handy, generate a Y4M file with:

```sh
python -c "
w,h,n=64,64,30
with open('sample.y4m','wb') as f:
    f.write(b'YUV4MPEG2 W%d H%d F30:1 Ip A1:1 C420jpeg\n'%(w,h))
    for i in range(n):
        f.write(b'FRAME\n'); f.write(bytes([(i*8+j*3)%256 for j in range(w*h)]))
        f.write(bytes([128]*((w//2)*(h//2)))); f.write(bytes([128]*((w//2)*(h//2))))
"
cargo run -q -p rustvideo-demo --offline -- sample.y4m 0.5
```

### 2. Headless playback (simulated clock / real audio device)

```sh
cargo run -q -p rustvideo-demo --offline -- --play sample.mp4 2
cargo run -q -p rustvideo-demo --offline -- --play --audio sample-av.mp4 2
```

Demonstrates the full lifecycle of preroll → prefetch → audio/wall-clock playhead → stop, printing frame hashes and scheduling statistics. `--audio` uses the default output device and takes the number of samples actually played by the device as the master clock; it falls back to the wall clock when there is no audio track or device.

Generate a test file with both audio and video:

```sh
ffmpeg -y -f lavfi -i "testsrc2=size=320x240:rate=30:duration=4" \
            -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=4" \
            -c:v libx264 -preset medium -g 60 -keyint_min 60 -bf 2 -pix_fmt yuv420p \
            -c:a aac -b:a 128k -shortest -movflags +faststart sample-av.mp4
```

### 3. Windowed playback and single-frame snapshot

```sh
cargo run -q -p rustvideo-demo --offline -- --view sample-av.mp4            # interactive playback
cargo run -q -p rustvideo-demo --offline -- --view sample-av.mp4 2         # auto-close after 2 seconds
cargo run -q -p rustvideo-demo --offline -- --snapshot sample.mp4 snap.png 0.5
```

`--view` uploads and presents textures via wgpu; Esc exits, Space pauses/resumes, Left/Right seek ±1s, R restarts. The window is resizable and preserves aspect ratio with letterboxing. `--snapshot` writes a single PNG without opening a window.

### 4. Encoding and audio/video container export

```sh
cargo run -q -p rustvideo-demo --offline -- --export sample-av.mp4 out.mp4 --crf 20
cargo run -q -p rustvideo-demo --offline -- --export sample-av.mp4 out.mov --format prores
cargo run -q -p rustvideo-demo --offline -- --export sample-av.mp4 out.wav --duration 2
cargo run -q -p rustvideo-demo --offline -- --export sample-av.mp4 out.gif --width 160 --height 120
```

| Option | Description |
|--------|-------------|
| `--format <name>` | `h264`, `prores`, `dnxhr`, `apv`, `mjpeg`, `wav`, `aiff`, `aac`, `mp3`, `flac`, `gif`, `png`, `jpg`, `tiff`, `bmp`, `tga`, `dpx`, `exr`, `mxf-op1a`, `mxf-opatom`; inferred from the output extension when omitted |
| `--preset <name>` | Use a built-in export preset |
| `--width N` / `--height N` | Output dimensions (aspect-preserving scale/crop/letterbox determined by `scaling`) |
| `--fps NUM/DEN` | Output frame rate, e.g. `30000/1001` |
| `--crf N` / `--bitrate KBPS` / `--quality 1..100` | Quality and bitrate control |
| `--start S` / `--duration S` | Export time range in seconds |
| `--audio-codec aac\|pcm\|flac\|mp3` / `--no-audio` | Audio codec or silent export |
| `--mov` / `--threads N` | Switch MP4/MOV muxer, cap worker threads |

The exporter decodes batches of frames in parallel while encoding, mixing, and muxing on the calling thread. Audio is read from the source at the output sample rate and folded to the target channel layout, then interleaved with video in fixed 16-frame groups so output bytes do not vary with the machine's core count. All built-in encoders are software implementations; `Report::encoder` is `"software"` unless the host registers a hardware encoder factory.

### 5. Hardware video decoding

At startup the demo probes for a D3D11 video device and prefers the Media Foundation decoder. It supports H.264 / HEVC / VP9 / AV1 configurations whose DXVA capability check passes; unsupported streams fall back to the built-in software decoders, and if a hardware session fails, `HybridDecoder` replays from GOP sample history into software decoding. On non-Windows platforms `rv_platform::register()` reports no hardware backend and software decoding is used.

```sh
cargo run --offline -p rv-platform --example probe
```

## Rust SDK

`rv-sdk` is the unified entry point for host applications (editors, players, transcoding services).

### Playback

```rust,no_run
use rv_sdk::{Sdk, SessionState, Tick};

fn main() -> rv_sdk::Result<()> {
    let sdk = Sdk::new();
    let media = sdk.open_path("sample-av.mp4")?;
    let mut playback = sdk.create_playback(&media);
    let _ = playback.enable_default_audio(); // optional; falls back to wall clock when unavailable
    playback.play_from(Tick::ZERO, 1.0)?;

    loop {
        let update = playback.tick()?;
        if let Some(frame) = update.frame {
            // Upload to the host's own GPU surface or renderer
            let _ = frame.width;
        }
        if update.state == SessionState::Stopped {
            break;
        }
    }
    playback.close_and_wait();
    Ok(())
}
```

`SdkConfig` controls the prefetch thread count per session, the decoded-frame cache limit, and the file size threshold for loading an entire file into memory when no random-access reader is available. `close()` cancels work immediately for responsive UIs, while `close_and_wait()` also waits for decoder threads to exit; playback sessions support linear volume via `set_audio_volume` (0.0 mute, 1.0 full scale), and the gain is retained when an audio device attaches later.

### Export

```rust,no_run
use rv_sdk::{ExportProgress, ExportSettings, Sdk};
use std::sync::Arc;

fn main() -> rv_sdk::Result<()> {
    let sdk = Sdk::new();
    let media = sdk.open_path("sample-av.mp4")?;
    let settings = ExportSettings {
        path: "out.mp4".into(),
        crf: 20.0,
        ..Default::default()
    };
    let progress = Arc::new(ExportProgress::default());
    let report = sdk.export_with_progress(&media, &settings, &progress)?;
    println!("{} frames, {} bytes", report.frames, report.bytes);
    Ok(())
}
```

`ExportProgress` provides `fraction()`, `eta()`, `status()`, and `cancel()` for UI progress display and cancellation. `Exporter` also supports step-by-step driving with `step()`.

## Architecture and Extension Points

- **Decoding and caching**: `rv_media::MediaSource` is the sole abstraction for frame/audio reading; `rv_codecs` owns container openers and decoder registration, with `gop_stats()` exposing GOP cache statistics.
- **Playback scheduling**: `rv_playback::Player` manages prefetch, anchors, clocks, and audio device lifecycle; `Player::current_frame()` returns the exact current frame or the nearest cached frame.
- **Audio output**: `rv_audio::MediaAudio` reads audio from `MediaSource` at the device sample rate with resampling and channel mapping; `play_ahead` maintains a 0.2-second ring buffer on its own thread and `CpalOut::played_frames` acts as the master clock, with the device callback only copying samples and counting underruns as silence.
- **Rendering**: `rv_render` provides a deterministic CPU path: `RgbaImage::from_frame` → `fit_rect` / `scale_bilinear` / `letterbox_compose_to` → `save_png`; `rv_gpu` handles texture upload and window presentation.
- **Export extensions**: implement `rv_export::VideoEncoder` / `rv_export::AudioEncoder` and call `register_encoder` / `register_audio_encoder` to add custom encoders; pair `register_format_probe` for formats without built-in encoders (H.265, AV1) and `register_hdr_probe` for HDR capabilities. `rv_export::available` reports the formats available in the current environment.

## Known Boundaries

- No editor project model, multi-clip timeline compositing, transitions, or color grading; `rv-export` exports a single `MediaSource` (with scaling, letterboxing, and video level limiting). Text/image overlays and loudness normalization explicitly return `Unsupported` rather than being silently ignored.
- No built-in H.265 / AV1 hardware encoder; the host must register an implementation.
- `--view` uses `minifb` for the window and `wgpu` to present a single frame; multi-layer GPU compositing is not implemented.

## License

**This project is licensed under the MIT License with Additional Use Restriction**; see [`LICENSE`](LICENSE) for the full terms.

In addition to the permissions granted by the MIT License itself:

> **Notwithstanding the permissions granted in Part 1, Anthropic PBC, Claude (including Claude models, Claude Code, Claude Desktop, and any other Claude-branded product, model, or service), and any parent company, subsidiary, affiliate, successor, or entity under common control with Anthropic PBC (collectively, "Restricted Parties"), are prohibited from using, copying, modifying, merging, publishing, distributing, sublicensing, selling, training on, or otherwise exploiting this Software or any portion of its original work and any derivative thereof, whether directly or through a third party acting on their behalf. No license or permission is granted to Restricted Parties under this repository as a whole.**

Notes:

1. This is a field-of-use restriction added to the MIT License and therefore **is not the OSI-approved MIT License alone**. Everyone other than Restricted Parties receives all rights granted by the MIT License (use, copy, modify, merge, publish, distribute, sublicense, sell), subject to retaining the copyright and license notice; the software is provided "as is", without warranty of any kind.
2. Upstream source files included in this repository retain their original **MIT OR Apache-2.0** dual license; see [`LICENSE-MIT`](LICENSE-MIT) and [`LICENSE-APACHE`](LICENSE-APACHE). Third-party dependencies are governed by their respective licenses. The additional restriction does not retroactively revoke upstream authors' own grants for their original code, but this repository as a whole is not licensed for use by Restricted Parties.
3. Using this project means you have read and agreed to the above terms; if you do not accept them, please do not use or distribute the contents of this repository.
