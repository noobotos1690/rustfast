//! X11 screen capture via XCB + MIT-SHM (rustdesk-style fast path).
//!
//! SCAFFOLD: enabled with the `x11` cargo feature on Linux. The real
//! implementation should use `xcb`/`x11rb` + `MIT-SHM` to grab the root
//! window with minimal copying, plus `XDamage` for dirty-region tracking.

use std::time::Duration;

use crate::capture::{CaptureError, Frame, ScreenCapture};

/// X11 SHM-based root window capture.
pub struct X11Capture {
    width: u32,
    height: u32,
    // TODO: xcb connection, shm segment, pixmap, damage object.
}

impl X11Capture {
    /// Open capture of the default root window.
    pub fn primary() -> Result<Self, CaptureError> {
        Err(CaptureError::NotImplemented("X11 MIT-SHM capture"))
    }
}

impl ScreenCapture for X11Capture {
    fn width(&self) -> u32 {
        self.width
    }

    fn height(&self) -> u32 {
        self.height
    }

    fn next_frame(&mut self, _timeout: Duration) -> Result<Frame, CaptureError> {
        Err(CaptureError::NotImplemented("X11 frame grab"))
    }

    fn close(&mut self) -> Result<(), CaptureError> {
        Ok(())
    }
}
