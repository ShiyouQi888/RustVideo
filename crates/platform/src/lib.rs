//! Platform hardware video decoding. Windows uses Media Foundation decoder MFTs backed by
//! Direct3D 11/DXVA. Unsupported streams decline to the software decoder; runtime failures are
//! replayed through the software decoder by [`HybridDecoder`].

#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unimplemented,
        clippy::todo,
        clippy::unreachable
    )
)]

#[cfg(target_os = "windows")]
mod annexb;
#[cfg(target_os = "windows")]
mod biplanar;
mod hybrid;
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub mod media_foundation;

pub use hybrid::HybridDecoder;
#[allow(unsafe_code)]
pub mod surface;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Availability {
    Available(&'static str),
    Unavailable(&'static str),
}

/// Registers the current OS decoder ahead of software decoders. Call once during application startup.
pub fn register() -> Availability {
    #[cfg(target_os = "windows")]
    {
        if !media_foundation::available() {
            return Availability::Unavailable(
                "Media Foundation / Direct3D 11 video device unavailable",
            );
        }
        rv_codecs::register_video_decoder(media_foundation_factory);
        rv_codecs::hw::set_hw_backend("Media Foundation / DXVA");
        return Availability::Available("Media Foundation / DXVA");
    }
    #[cfg(not(target_os = "windows"))]
    {
        Availability::Unavailable("no hardware decoder backend for this platform")
    }
}

/// Whether this process has registered a platform decoder factory.
pub fn registered() -> bool {
    #[cfg(target_os = "windows")]
    {
        rv_codecs::video_decoder_registered(media_foundation_factory)
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

#[cfg(target_os = "windows")]
fn media_foundation_factory(
    entry: &rv_isobmff::SampleEntry,
) -> Option<rv_codecs::Result<Box<dyn rv_codecs::VideoDecoder>>> {
    if !rv_codecs::hw::hardware_decoding() {
        return None;
    }
    let info = media_foundation::stream_info(entry)?;
    match media_foundation::MfDecoder::new(info.clone()) {
        Ok(decoder) => Some(Ok(Box::new(HybridDecoder::new(
            Box::new(decoder),
            entry.clone(),
            info,
        )))),
        Err(error) => {
            log::info!(
                "hardware decoding declined for {} video: {error}",
                entry.codec.name()
            );
            rv_codecs::hw::note_hw_declined();
            None
        }
    }
}
