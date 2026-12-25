//! A thin window presenter over `minifb`.
//!
//! It owns the OS window and the window-sized RGBA canvas; callers hand it a [`VideoFrame`] (or
//! an [`RgbaImage`]) and it scales, letterboxes and uploads to the back buffer. Keyboard state is
//! exposed so the demo/viewer can bind transport keys without depending on minifb directly.

use minifb::{Key, KeyRepeat, Scale, ScaleMode, Window, WindowOptions};

use rv_frame::VideoFrame;

use crate::buffer::{RgbaImage, letterbox_compose_to, to_window_words};

#[derive(Debug)]
pub struct WindowError(String);

impl std::fmt::Display for WindowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for WindowError {}

/// A resizable window that shows RGBA frames with aspect-preserving scaling.
pub struct PresentedWindow {
    window: Window,
    words: Vec<u32>,
    size: (usize, usize),
    canvas: RgbaImage,
}

impl PresentedWindow {
    /// Open a window. `width × height` is the initial back-buffer size; the window is resizable.
    pub fn new(title: &str, width: usize, height: usize) -> Result<Self, WindowError> {
        let w = width.max(1);
        let h = height.max(1);
        let window = Window::new(
            title,
            w,
            h,
            WindowOptions {
                resize: true,
                scale: Scale::X1,
                scale_mode: ScaleMode::Stretch,
                ..WindowOptions::default()
            },
        )
        .map_err(|e| WindowError(format!("cannot open window: {e}")))?;
        Ok(Self {
            window,
            words: Vec::with_capacity(w * h),
            size: (w, h),
            canvas: RgbaImage::black(w, h),
        })
    }

    /// Current window size in pixels.
    pub fn size(&self) -> (usize, usize) {
        self.size
    }

    pub fn is_open(&self) -> bool {
        self.window.is_open()
    }

    pub fn is_key_down(&self, key: Key) -> bool {
        self.window.is_key_down(key)
    }

    /// Whether `key` was pressed since the previous call.
    pub fn is_key_pressed(&self, key: Key) -> bool {
        self.window.is_key_pressed(key, KeyRepeat::No)
    }

    pub fn set_title(&mut self, title: &str) {
        self.window.set_title(title);
    }

    /// Present an image exactly into the back buffer (no scaling: `img` should match the window).
    pub fn present(&mut self, img: &RgbaImage) -> Result<(), WindowError> {
        if img.is_empty() {
            return Ok(());
        }
        self.words = to_window_words(img);
        self.window
            .update_with_buffer(&self.words, img.w, img.h)
            .map_err(|e| WindowError(format!("present: {e}")))
    }

    /// Show a decoded frame: scale to the current window size with letterbox bars. Tracks window
    /// resizes between calls.
    pub fn show_frame(&mut self, frame: &VideoFrame) -> Result<(), WindowError> {
        let (ww, wh) = self.window.get_size();
        if ww > 0 && wh > 0 && (ww, wh) != self.size {
            self.size = (ww, wh);
            self.canvas = RgbaImage::black(ww, wh);
        }
        let src = RgbaImage::from_frame(frame);
        let composed = letterbox_compose_to(&src, self.size.0, self.size.1);
        self.present(&composed)
    }

    /// Show an already-RGBA image, fitted to the window with letterbox bars.
    pub fn show_rgba(&mut self, img: &RgbaImage) -> Result<(), WindowError> {
        let (ww, wh) = self.window.get_size();
        if ww > 0 && wh > 0 && (ww, wh) != self.size {
            self.size = (ww, wh);
            self.canvas = RgbaImage::black(ww, wh);
        }
        let composed = letterbox_compose_to(img, self.size.0, self.size.1);
        self.present(&composed)
    }
}

/// Re-exported transport-relevant keys so callers do not depend on `minifb` directly.
pub mod keys {
    pub use minifb::Key::{Escape, Left, R, Right, Space};
}
