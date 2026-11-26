//! File transfer subsystem.
//!
//! Two transports behind one [`TransferEngine`] interface:
//!
//! - [`resumable::LibfwTransfer`] — high-performance resumable HTTP transfer
//!   via `libfw` (session upload protocol, `Range` downloads, adaptive
//!   tuning). Used when the peer runs a libfw server.
//! - [`remote_fs::SshTransfer`] — SFTP/SCP fallback via `remotefs-rs`
//!   (`remotefs-ssh` with the pure-Rust `russh` backend).

pub mod remote_fs;
pub mod resumable;

use std::path::{Path, PathBuf};

use thiserror::Error;

/// Direction of a transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Upload,
    Download,
}

/// A remote endpoint descriptor.
#[derive(Debug, Clone)]
pub struct RemoteTarget {
    /// Display name / host identifier.
    pub host: String,
    /// Remote path (POSIX separators for SSH, virtual path for libfw).
    pub path: String,
}

impl RemoteTarget {
    pub fn new(host: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            path: path.into(),
        }
    }
}

#[derive(Debug, Error)]
pub enum TransferError {
    #[error("libfw transfer failed: {0}")]
    Libfw(#[from] libfw_client::LibfwError),
    #[error("remote fs error: {0}")]
    RemoteFs(#[from] remotefs::RemoteError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("transfer failed: {0}")]
    Message(String),
    #[error("transfer cancelled")]
    Cancelled,
    #[error("unsupported operation: {0}")]
    Unsupported(&'static str),
}

/// High-level file transfer operations, object-safe for dyn dispatch.
#[async_trait::async_trait]
pub trait TransferEngine: Send + Sync {
    /// Upload `local` to `remote.path`.
    async fn upload(&self, local: &Path, remote: &RemoteTarget) -> Result<u64, TransferError>;
    /// Download `remote.path` to `local`.
    async fn download(&self, remote: &RemoteTarget, local: &Path) -> Result<u64, TransferError>;
    /// List entries under `remote.path`.
    async fn list(&self, remote: &RemoteTarget) -> Result<Vec<remote_fs::RemoteEntry>, TransferError>;
}

/// Upload `local_path` to `remote_path` on a libfw server at `server_addr`
/// (e.g. `http://127.0.0.1:8080`), resuming automatically if a previous
/// transfer was interrupted. Returns bytes transferred.
///
/// Uses an empty bearer token; pass [`send_file_with_token`] when the server
/// requires auth.
pub async fn send_file(
    server_addr: &str,
    local_path: &Path,
    remote_path: &str,
) -> Result<u64, TransferError> {
    send_file_with_token(server_addr, "", local_path, remote_path).await
}

/// Like [`send_file`] but with an explicit bearer token.
pub async fn send_file_with_token(
    server_addr: &str,
    token: &str,
    local_path: &Path,
    remote_path: &str,
) -> Result<u64, TransferError> {
    let engine = resumable::LibfwTransfer::new(
        server_addr.to_string(),
        token.to_string(),
        libfw_client::ClientConfig::default(),
    );
    engine
        .upload(local_path, &RemoteTarget::new(server_addr, remote_path))
        .await
}

/// Shared SSH credentials for the remotefs fallback.
#[derive(Debug, Clone)]
pub struct SshCredentials {
    pub username: String,
    pub password: Option<String>,
    pub port: u16,
    pub key_path: Option<PathBuf>,
}

impl SshCredentials {
    pub fn password(user: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            username: user.into(),
            password: Some(password.into()),
            port: 22,
            key_path: None,
        }
    }
}
