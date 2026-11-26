//! GUI client crate.
//!
//! SCAFFOLD: wires the workspace crates together behind a small session
//! facade. A concrete GUI toolkit (eframe/egui is the usual choice for
//! Rust desktop apps) is intentionally not pulled in yet — add it when the
//! first real screen lands.

use std::path::PathBuf;

use file_transfer::{remote_fs::SshTransfer, resumable::LibfwTransfer, RemoteTarget, SshCredentials, TransferEngine};
use streaming::{primary_capture, ScreenCapture};
use virtual_display::{DisplayMode, VirtualDisplayManager};

/// Errors surfaced by the client session facade.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("capture error: {0}")]
    Capture(#[from] streaming::CaptureError),
    #[error("encoder error: {0}")]
    Encoder(#[from] streaming::EncoderError),
    #[error("transfer error: {0}")]
    Transfer(#[from] file_transfer::TransferError),
    #[error("virtual display error: {0}")]
    VirtualDisplay(#[from] virtual_display::VirtualDisplayError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Which transport a session uses for file transfer.
#[derive(Debug, Clone)]
pub enum TransferBackend {
    /// libfw resumable HTTP (peer must run a libfw server).
    Libfw { url: String, token: String },
    /// SFTP via remotefs-rs.
    Sftp { host: String, creds: SshCredentials },
}

/// A connected remote-desktop session.
///
/// Owns the capture source, encoder and transfer engine for one peer.
pub struct RemoteSession {
    /// Local screen capture (host side) — `None` in viewer-only mode.
    pub capture: Option<Box<dyn ScreenCapture>>,
    /// File transfer engine.
    pub transfers: Box<dyn TransferEngine>,
    /// Virtual display manager (headless host side).
    pub displays: Option<VirtualDisplayManager>,
}

impl RemoteSession {
    /// Set up a host-side session: capture primary display, libfw transfers,
    /// and virtual display management.
    pub async fn host_session(libfw_url: &str, libfw_token: &str) -> Result<Self, ClientError> {
        let capture = primary_capture().ok();
        let transfers = Box::new(LibfwTransfer::new(
            libfw_url.to_string(),
            libfw_token.to_string(),
            Default::default(),
        ));
        let displays = VirtualDisplayManager::connect().await.ok();
        Ok(Self {
            capture,
            transfers,
            displays,
        })
    }

    /// Set up a viewer-side session with SFTP file transfer only.
    pub fn viewer_session(host: &str, creds: SshCredentials) -> Self {
        Self {
            capture: None,
            transfers: Box::new(SshTransfer::new(host, creds)),
            displays: None,
        }
    }

    /// Grab the next captured frame and push it through the encoder.
    ///
    /// Returns encoded H.264 packets; wire them to the transport layer.
    pub fn encode_frame(
        &mut self,
        encoder: &mut streaming::H264Encoder,
    ) -> Result<Vec<streaming::EncodedFrame>, ClientError> {
        let Some(capture) = self.capture.as_mut() else {
            return Ok(Vec::new());
        };
        let frame = capture.next_frame(std::time::Duration::from_millis(16))?;
        Ok(encoder.encode(&frame)?)
    }

    /// Convenience: download `remote` to a local path.
    pub async fn fetch(&self, remote: &RemoteTarget, local: &PathBuf) -> Result<u64, ClientError> {
        Ok(self.transfers.download(remote, local).await?)
    }

    /// Convenience: create a 1080p60 virtual monitor and commit it.
    pub async fn add_headless_display(&mut self, name: &str) -> Result<(), ClientError> {
        if let Some(displays) = self.displays.as_mut() {
            displays.add_monitor(name, vec![DisplayMode::hd1080()])?;
            displays.commit().await?;
        }
        Ok(())
    }
}
