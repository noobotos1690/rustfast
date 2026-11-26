//! Screen capture abstraction.
//!
//! Inspired by rustdesk's `ScreenCapturer` trait: one trait, one method that
//! blocks until a new frame is available (or the timeout expires), plus
//! cheap accessors for the capture geometry.

use std::time::Duration;

use thiserror::Error;

/// Pixel layouts a capture backend may deliver.
///
/// Encoders consume these directly; conversion to the codec's native layout
/// (e.g. YUV420P for H.264) happens in the encoder via swscale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Rgba,
    Bgra,
    Rgb,
    Bgr,
    Nv12,
    Yuv420p,
}

impl PixelFormat {
    /// Bytes per pixel for packed formats; planar formats return the luma
    /// stride factor only (callers should use [`crate::encoder`] helpers).
    pub fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::Rgba | Self::Bgra => 4,
            Self::Rgb | Self::Bgr => 3,
            Self::Nv12 | Self::Yuv420p => 1,
        }
    }
}

/// A single captured video frame.
#[derive(Debug, Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// Bytes between the start of two consecutive rows.
    pub stride: u32,
    pub format: PixelFormat,
    /// Tightly packed or stride-padded pixel data, row-major.
    pub data: Vec<u8>,
    /// Presentation timestamp in microseconds since capture start.
    pub timestamp_us: u64,
}

impl Frame {
    pub fn new(width: u32, height: u32, stride: u32, format: PixelFormat, data: Vec<u8>) -> Self {
        Self {
            width,
            height,
            stride,
            format,
            data,
            timestamp_us: 0,
        }
    }
}

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("no suitable display/output found")]
    DisplayNotFound,
    #[error("capture backend is not implemented yet: {0}")]
    NotImplemented(&'static str),
    #[error("capture backend error: {0}")]
    Backend(String),
    #[error("frame acquisition timed out")]
    Timeout,
    #[error("unsupported platform")]
    Unsupported,
}

/// A screen capture source.
///
/// Implementations must be `Send` so frames can be pumped from a dedicated
/// capture thread while the encoder runs elsewhere.
pub trait ScreenCapture: Send {
    /// Capture width in pixels.
    fn width(&self) -> u32;
    /// Capture height in pixels.
    fn height(&self) -> u32;
    /// Block until a new frame is available or `timeout` elapses.
    ///
    /// Returning `Err(CaptureError::Backend)` on timeout is discouraged;
    /// prefer `Ok` with the last frame or a dedicated `WouldBlock`-style
    /// error once one exists.
    fn next_frame(&mut self, timeout: Duration) -> Result<Frame, CaptureError>;
    /// Release OS resources (duplication object, pipewire stream, ...).
    fn close(&mut self) -> Result<(), CaptureError> {
        Ok(())
    }
}

#[cfg(windows)]
pub mod dxgi;
#[cfg(target_os = "linux")]
pub mod pipewire;
#[cfg(all(target_os = "linux", feature = "x11"))]
pub mod x11;

/// Create the platform-default capture backend for the primary display.
pub fn primary_capture() -> Result<Box<dyn ScreenCapture>, CaptureError> {
    platform_default()
}

#[cfg(windows)]
fn platform_default() -> Result<Box<dyn ScreenCapture>, CaptureError> {
    Ok(Box::new(dxgi::DxgiCapture::primary()?))
}

#[cfg(target_os = "linux")]
fn platform_default() -> Result<Box<dyn ScreenCapture>, CaptureError> {
    // PipeWire (Wayland/portal) is the primary path; X11 is opt-in via feature.
    Ok(Box::new(pipewire::PipeWireCapture::primary()?))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn platform_default() -> Result<Box<dyn ScreenCapture>, CaptureError> {
    Err(CaptureError::Unsupported)
}
