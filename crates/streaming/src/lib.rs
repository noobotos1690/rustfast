//! Screen capture backends and H.264 encoding.
//!
//! Architecture follows the rustdesk model: a platform-specific
//! [`ScreenCapture`] implementation produces raw frames which are fed into a
//! low-latency [`H264Encoder`]. Captured frames are currently copied into a
//! contiguous buffer; the intended zero-copy path is DMA-BUF (Linux) /
//! shared GPU texture (Windows) once the encoder accepts hardware frames.

pub mod capture;
pub mod encoder;

pub use capture::{primary_capture, CaptureError, Frame, PixelFormat, ScreenCapture};
pub use encoder::{EncodedFrame, EncoderConfig, EncoderError, H264Encoder};
