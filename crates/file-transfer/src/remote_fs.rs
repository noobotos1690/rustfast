//! SFTP/SCP fallback via `remotefs-rs` (`remotefs-ssh`, russh backend).
//!
//! Used when the peer does not run a libfw server. `RusshSftpFs` /
//! `RusshScpFs` implement remotefs' [`AsyncRemoteFs`] contract; we hold the
//! client behind a mutex and (re)connect lazily per operation.
//!
//! NOTE: `NoCheckServerKey` accepts any host key — replace with a verifying
//! handler before production use.

use std::path::{Path, PathBuf};
use std::time::Duration;

use remotefs::fs::{ReadOptions, WriteOptions};
use remotefs::AsyncRemoteFs;
use remotefs_ssh::{NoCheckServerKey, RusshScpFs, RusshSftpFs, SshOpts};
use tokio::sync::Mutex;
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

use crate::{RemoteTarget, SshCredentials, TransferEngine, TransferError};

/// Which SSH subsystem to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SshProtocol {
    /// Full-featured SFTP (preferred).
    #[default]
    Sftp,
    /// SCP-only fallback (simpler, fewer round-trips per file).
    Scp,
}

/// A directory entry returned by [`TransferEngine::list`].
#[derive(Debug, Clone)]
pub struct RemoteEntry {
    pub name: String,
    pub path: String,
    pub size: u64,
    pub is_dir: bool,
    /// Seconds since UNIX epoch, 0 when unknown.
    pub modified_unix: u64,
}

/// SSH/SFTP transfer engine backed by remotefs-rs.
pub struct SshTransfer {
    host: String,
    creds: SshCredentials,
    protocol: SshProtocol,
    client: Mutex<Option<Box<dyn AsyncRemoteFs>>>,
}

impl SshTransfer {
    /// Build an engine for `host` with the given credentials.
    pub fn new(host: impl Into<String>, creds: SshCredentials) -> Self {
        Self {
            host: host.into(),
            creds,
            protocol: SshProtocol::Sftp,
            client: Mutex::new(None),
        }
    }

    /// Select SCP instead of SFTP.
    pub fn with_protocol(mut self, protocol: SshProtocol) -> Self {
        self.protocol = protocol;
        self
    }

    fn ssh_opts(&self) -> SshOpts {
        let mut opts = SshOpts::new(&self.host)
            .port(self.creds.port)
            .username(&self.creds.username)
            .connection_timeout(Duration::from_secs(10));
        if let Some(password) = &self.creds.password {
            opts = opts.password(password.clone());
        }
        opts
    }

    fn spawn_client(&self) -> Box<dyn AsyncRemoteFs> {
        let opts = self.ssh_opts();
        match self.protocol {
            SshProtocol::Sftp => Box::new(RusshSftpFs::<NoCheckServerKey>::new(opts)),
            SshProtocol::Scp => Box::new(RusshScpFs::<NoCheckServerKey>::new(opts)),
        }
    }

    /// Ensure a connected client exists; reconnects on demand.
    async fn lock_client(
        &self,
    ) -> Result<tokio::sync::MutexGuard<'_, Option<Box<dyn AsyncRemoteFs>>>, TransferError> {
        let mut guard = self.client.lock().await;
        let needs_connect = match guard.as_ref() {
            Some(fs) => !fs.is_connected(),
            None => true,
        };
        if needs_connect {
            let mut fs = self.spawn_client();
            fs.connect().await?;
            *guard = Some(fs);
        }
        Ok(guard)
    }
}

/// remotefs requires absolute remote paths.
fn absolute(path: &str) -> PathBuf {
    let p = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    PathBuf::from(p)
}

#[async_trait::async_trait]
impl TransferEngine for SshTransfer {
    async fn upload(&self, local: &Path, remote: &RemoteTarget) -> Result<u64, TransferError> {
        let guard = self.lock_client().await?;
        let fs = guard.as_ref().expect("client just connected");

        let file = tokio::fs::File::open(local).await?;
        let opts = WriteOptions::default().size_hint(file.metadata().await?.len());
        let remote_path = absolute(&remote.path);
        let written = fs
            .write_file(&remote_path, &opts, &mut file.compat())
            .await?;
        Ok(written)
    }

    async fn download(&self, remote: &RemoteTarget, local: &Path) -> Result<u64, TransferError> {
        let guard = self.lock_client().await?;
        let fs = guard.as_ref().expect("client just connected");

        let file = tokio::fs::File::create(local).await?;
        let remote_path = absolute(&remote.path);
        let read = fs
            .read_file(&remote_path, &ReadOptions::default(), &mut file.compat_write())
            .await?;
        Ok(read)
    }

    async fn list(&self, remote: &RemoteTarget) -> Result<Vec<RemoteEntry>, TransferError> {
        let guard = self.lock_client().await?;
        let fs = guard.as_ref().expect("client just connected");

        let dir = absolute(&remote.path);
        let entries = fs.list_dir(&dir).await?;
        Ok(entries
            .iter()
            .map(|f| RemoteEntry {
                name: f.name(),
                path: f.path().to_string_lossy().into_owned(),
                size: f.metadata.size.unwrap_or(0),
                is_dir: f.is_dir(),
                modified_unix: f
                    .metadata
                    .modified
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
            })
            .collect())
    }
}
