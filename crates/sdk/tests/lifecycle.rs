use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rv_sdk::{ExportProgress, ExportSettings, Sdk, SessionState, Tick};

fn sample_av() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .expect("sdk crate is nested under workspace crates")
        .join("sample-av.mp4")
}

fn temporary_media_path() -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is after UNIX epoch")
        .as_nanos();
    std::env::temp_dir().join(format!("rustvideo-sdk-lifecycle-{stamp}.mp4"))
}

#[test]
fn repeated_seek_and_close_release_media_file() {
    let path = temporary_media_path();
    fs::copy(sample_av(), &path).expect("copy sample media");

    let sdk = Sdk::new();
    let media = sdk.open_path(&path).expect("open sample media");
    let mut session = sdk.create_playback(&media);

    for millis in [0, 170, 80, 640, 230, 1_200, 40, 900] {
        session
            .seek(Tick::from_seconds_f64(millis as f64 / 1_000.0))
            .expect("seek while session is open");
    }
    // The first decode in a fresh process may initialize the Windows Media Foundation decoder,
    // which can take longer than a couple of seconds on a cold start.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut decoded_frame = None;
    while Instant::now() < deadline {
        let update = session
            .tick_at(Duration::from_millis(16))
            .expect("tick while session is open");
        decoded_frame = update.frame;
        if decoded_frame.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        decoded_frame.is_some(),
        "seek should produce a displayable frame"
    );

    session.close_and_wait();
    session.close_and_wait();
    assert_eq!(session.state(), SessionState::Closed);
    assert!(session.seek(Tick::ZERO).is_err());
    assert!(session.tick().is_err());

    drop(session);
    drop(media);
    fs::remove_file(&path).expect("closed session released the media file");
}

#[test]
fn nonblocking_close_is_idempotent_and_rejects_transport_calls() {
    let sdk = Sdk::new();
    let media = sdk.open_path(sample_av()).expect("open sample media");
    let mut session = sdk.create_playback(&media);

    session.close();
    session.close();
    assert_eq!(session.state(), SessionState::Closed);
    assert!(session.play().is_err());
    assert!(session.pause().is_err());
    assert!(session.resume().is_err());
    assert!(session.stop().is_err());
    assert!(session.seek(Tick::ZERO).is_err());
    assert!(session.set_loop(None).is_err());
    assert!(session.tick().is_err());
}

#[test]
fn invalid_open_and_play_requests_return_errors() {
    let sdk = Sdk::new();
    assert!(
        sdk.open_path("this-file-does-not-exist-rustvideo.mp4")
            .is_err()
    );

    let media = sdk.open_path(sample_av()).expect("open sample media");
    let mut session = sdk.create_playback(&media);
    session
        .set_audio_volume(0.35)
        .expect("set output gain before connecting audio");
    assert!((session.audio_volume() - 0.35).abs() < f32::EPSILON);
    session
        .set_audio_volume(-1.0)
        .expect("gain clamps to silence");
    assert_eq!(session.audio_volume(), 0.0);
    session
        .set_audio_volume(2.0)
        .expect("gain clamps to full level");
    assert_eq!(session.audio_volume(), 1.0);
    assert!(session.set_audio_volume(f32::NAN).is_err());
    assert_eq!(session.audio_volume(), 1.0);
    assert!(session.play_from(Tick::ZERO, 0.0).is_err());
    assert!(session.play_from(Tick::ZERO, f64::NAN).is_err());
    assert_eq!(session.state(), SessionState::Stopped);
    session.close_and_wait();
}

#[test]
fn sdk_exports_and_reopens_media() {
    let path = temporary_media_path();
    let sdk = Sdk::new();
    let media = sdk.open_path(sample_av()).expect("open sample media");
    let settings = ExportSettings {
        path: path.to_string_lossy().into_owned(),
        crf: 20.0,
        range: Some(rv_sdk::TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(0.4))),
        ..Default::default()
    };
    let progress = std::sync::Arc::new(ExportProgress::default());
    let report = sdk
        .export_with_progress(&media, &settings, &progress)
        .expect("export through the SDK");
    assert_eq!(report.frames, 12);
    assert!(report.bytes > 1000);
    assert!(progress.finished.load(std::sync::atomic::Ordering::Relaxed));
    let exported = sdk.open_path(&path).expect("reopen exported file");
    assert!(exported.info().has_video());
    assert!(exported.info().has_audio());
    drop(exported);
    let _ = fs::remove_file(&path);
}
