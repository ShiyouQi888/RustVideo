//! Software rendering and presentation for RustVideo.
//!
//! The decode core stops at `VideoFrame`; this crate turns them into what a display needs:
//!
//! - [`buffer`]: straight RGBA8 images, aspect-preserving fit (letterbox), bilinear scaling, and
//!   conversion to the `0x00RRGGBB` words a window back buffer takes. Pure functions, testable
//!   without a display.
//! - [`png_out`]: write an RGBA8 image to a PNG file (headless snapshots / tests).
//! - [`window`]: a thin `minifb` window that presents RGBA frames, reports keys and close.
//!
//! Rendering is deliberately software (CPU): one frame from a `VideoFrame` through a scaler into
//! a window-sized buffer. A GPU path would be a different presenter implementing the same seam.

pub mod buffer;
pub mod png_out;
pub mod window;

pub use buffer::{RgbaImage, fit_rect, letterbox_compose_to, scale_bilinear, to_window_words};
pub use png_out::save_png;
pub use window::{PresentedWindow, WindowError};
