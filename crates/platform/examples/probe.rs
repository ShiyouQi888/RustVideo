fn main() {
    println!("hardware video decoding: {:?}", rv_platform::register());
    println!("registered: {}", rv_platform::registered());
    println!("backend: {:?}", rv_codecs::hw::hw_backend());
    let Some(path) = std::env::args().nth(1) else {
        return;
    };
    let source = match rv_media::open_path(std::path::Path::new(&path), &rv_codecs::openers()) {
        Ok(source) => source,
        Err(error) => {
            eprintln!("open failed: {error}");
            std::process::exit(1);
        }
    };
    let before = rv_codecs::hw::hw_stats();
    match source.video_frame(rv_media::FrameRequest::full(rv_time::Tick::ZERO)) {
        Ok(frame) => println!(
            "decoded {}x{}; hardware frames: {}",
            frame.width,
            frame.height,
            rv_codecs::hw::hw_stats().frames - before.frames
        ),
        Err(error) => {
            eprintln!("decode failed: {error}");
            std::process::exit(1);
        }
    }
}
