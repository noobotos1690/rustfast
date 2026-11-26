//! Linux screen capture via PipeWire (Wayland) with XDG desktop portal
//! negotiation, falling back conceptually to the X11 path in `x11.rs`.
//!
//! SCAFFOLD: PipeWire streams deliver DMA-BUF or SHM buffers through
//! `pipewire`/`spa` — the intended design is to receive `Video` buffers in a
//! `Rc`-free callback and forward them into the encoder without copies when
//! the format is DMA-BUF capable.

use std::time::Duration;

use crate::capture::{CaptureError, Frame, ScreenCapture};

/// PipeWire screen capture stream.
pub struct PipeWireCapture {
    width: u32,
    height: u32,
    // TODO: pipewire::core::MainLoop + Context + Stream,
    // portal RemoteDesktop session handle, spa video info.
}

impl PipeWireCapture {
    /// Open the primary screen through the XDG desktop portal.
    pub fn primary() -> Result<Self, CaptureError> {
        Self::new(0)
    }

    /// Open a monitor by index.
    pub fn new(_monitor_index: usize) -> Result<Self, CaptureError> {
        // TODO: connect to pipewire, request portal screen-cast permission,
        // negotiate SPA video format (prefer DMA-BUF BGRx/RGBx, else SHM).
        Err(CaptureError::NotImplemented("PipeWire portal capture"))
    }
}

impl ScreenCapture for PipeWireCapture {
    fn width(&self) -> u32 {
        self.width
    }

    fn height(&self) -> u32 {
        self.height
    }

    fn next_frame(&mut self, _timeout: Duration) -> Result<Frame, CaptureError> {
        Err(CaptureError::NotImplemented("PipeWire frame pump"))
    }

    fn close(&mut self) -> Result<(), CaptureError> {
        Ok(())
    }
}
