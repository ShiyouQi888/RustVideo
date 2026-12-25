//! Owned minifb window + wgpu surface bridge. This is the narrow FFI boundary needed because
//! minifb's native window is not `Sync`, while wgpu's safe surface constructor requires that.

use minifb::Window;
use raw_window_handle::{DisplayHandle, HasDisplayHandle, RawDisplayHandle};

#[derive(Debug)]
struct DisplayHandleOwner(RawDisplayHandle);

// SAFETY: the raw display handle is an opaque OS identifier. The associated native window is
// owned by `WindowSurface` for the lifetime of the wgpu instance and surface.
unsafe impl Send for DisplayHandleOwner {}
// SAFETY: same invariant as `Send`; wgpu only reads this copied handle during instance setup.
unsafe impl Sync for DisplayHandleOwner {}

impl HasDisplayHandle for DisplayHandleOwner {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, raw_window_handle::HandleError> {
        // SAFETY: the parent owner keeps the native window/display alive while wgpu uses it.
        Ok(unsafe { DisplayHandle::borrow_raw(self.0) })
    }
}

/// Owns the native window for at least as long as its wgpu surface.
///
/// Field order is intentional: Rust drops fields in declaration order, so the surface is retired
/// before the native window it was created from.
pub struct WindowSurface {
    surface: wgpu::Surface<'static>,
    window: Window,
}

impl WindowSurface {
    pub fn new(window: Window) -> Result<(wgpu::Instance, Self), String> {
        let raw_display = window.display_handle().map_err(|e| e.to_string())?.as_raw();
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(
            Box::new(DisplayHandleOwner(raw_display)),
        ));
        // SAFETY: `window` is moved into this owner and outlives `surface`; `surface` is declared
        // first so it is dropped before the window. The handles are only used by wgpu to create
        // the platform surface and are not retained by this function after construction.
        let target = unsafe { wgpu::SurfaceTargetUnsafe::from_window(&window) }
            .map_err(|e| e.to_string())?;
        // SAFETY: the ownership/lifetime guarantee above is maintained by this struct.
        let surface =
            unsafe { instance.create_surface_unsafe(target) }.map_err(|e| e.to_string())?;
        Ok((instance, Self { surface, window }))
    }

    pub fn surface(&self) -> &wgpu::Surface<'static> {
        &self.surface
    }
    pub fn window(&self) -> &Window {
        &self.window
    }
    pub fn window_mut(&mut self) -> &mut Window {
        &mut self.window
    }
}
