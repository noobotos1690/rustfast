//! Resumable HTTP transfers via `libfw` (`libfw-client` native transport).
//!
//! libfw speaks a session-based protocol: uploads report received ranges so
//! an interrupted transfer resumes server-side, downloads use HTTP `Range`
//! requests. `NativeClient` handles retries, adaptive tuning against
//! `/capabilities`, and zrip compression transparently.
//!
//! NOTE: `libfw_client::native::NativeClient` is `!Send`/`!Sync` (its tuning
//! engine uses `Rc`), so [`LibfwTransfer`] owns it on a dedicated thread
//! with its own current-thread tokio runtime and services requests over a
//! channel. Transfers are therefore serialized per client.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use libfw_client::native::{EventSink, NativeClient, NativeConfig, NativeEvent};
use libfw_client::ClientConfig;
use tokio::sync::{mpsc, oneshot};

use crate::remote_fs::RemoteEntry;
use crate::{RemoteTarget, TransferEngine, TransferError};

type Reply<T> = oneshot::Sender<Result<T, String>>;

enum Cmd {
    Upload {
        local: PathBuf,
        remote: String,
        reply: Reply<u64>,
    },
    Download {
        remote: String,
        local: PathBuf,
        reply: Reply<u64>,
    },
    List {
        dir: String,
        reply: Reply<Vec<RemoteEntry>>,
    },
    Shutdown,
}

/// libfw-backed transfer engine.
pub struct LibfwTransfer {
    tx: mpsc::Sender<Cmd>,
}

impl LibfwTransfer {
    /// Connect to a libfw server.
    ///
    /// `base_url` is the server root (e.g. `http://host:8080`), `token` the
    /// bearer token, `config` transfer tuning knobs.
    pub fn new(base_url: impl Into<String>, token: impl Into<String>, config: ClientConfig) -> Self {
        let config = NativeConfig::new(base_url, token).with_client(config);
        Self::with_config(config)
    }

    /// Same as [`Self::new`] but with a full [`NativeConfig`] (event sink,
    /// custom client knobs).
    pub fn with_config(config: NativeConfig) -> Self {
        let (tx, rx) = mpsc::channel::<Cmd>(64);

        std::thread::Builder::new()
            .name("libfw-client".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("failed to build libfw client runtime");
                rt.block_on(async move {
                    let client = NativeClient::with_config(config);
                    let local = tokio::task::LocalSet::new();
                    local
                        .run_until(async move {
                            let mut rx = rx;
                            while let Some(cmd) = rx.recv().await {
                                if matches!(cmd, Cmd::Shutdown) {
                                    break;
                                }
                                handle_cmd(&client, cmd).await;
                            }
                        })
                        .await;
                });
            })
            .expect("failed to spawn libfw client thread");

        Self { tx }
    }
}

async fn handle_cmd(client: &NativeClient, cmd: Cmd) {
    match cmd {
        Cmd::Upload { local, remote, reply } => {
            let result = client
                .upload_file(&local, &remote)
                .await
                .map_err(|e| e.to_string());
            let _ = reply.send(result);
        }
        Cmd::Download { remote, local, reply } => {
            let result = client
                .download_file(&remote, &local)
                .await
                .map_err(|e| e.to_string());
            let _ = reply.send(result);
        }
        Cmd::List { dir, reply } => {
            let result = client
                .list(&dir)
                .await
                .map(|files| {
                    files
                        .into_iter()
                        .map(|f| RemoteEntry {
                            name: f
                                .path
                                .rsplit('/')
                                .next()
                                .unwrap_or(&f.path)
                                .to_string(),
                            path: f.path,
                            size: f.size,
                            is_dir: f.is_dir,
                            modified_unix: f.mtime,
                        })
                        .collect()
                })
                .map_err(|e| e.to_string());
            let _ = reply.send(result);
        }
        Cmd::Shutdown => {}
    }
}

/// Build an [`EventSink`] from a closure, for progress reporting.
///
/// The sink runs on the libfw client thread; pair with a
/// `tokio::sync::mpsc` channel for async consumers.
pub fn event_sink<F>(f: F) -> EventSink
where
    F: Fn(NativeEvent) + Send + Sync + 'static,
{
    Arc::new(f)
}

#[async_trait::async_trait]
impl TransferEngine for LibfwTransfer {
    async fn upload(&self, local: &Path, remote: &RemoteTarget) -> Result<u64, TransferError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Cmd::Upload {
                local: local.to_path_buf(),
                remote: remote.path.clone(),
                reply,
            })
            .await
            .map_err(|_| TransferError::Cancelled)?;
        rx.await
            .map_err(|_| TransferError::Cancelled)?
            .map_err(|e| TransferError::Message(e))
    }

    async fn download(&self, remote: &RemoteTarget, local: &Path) -> Result<u64, TransferError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Cmd::Download {
                remote: remote.path.clone(),
                local: local.to_path_buf(),
                reply,
            })
            .await
            .map_err(|_| TransferError::Cancelled)?;
        rx.await
            .map_err(|_| TransferError::Cancelled)?
            .map_err(|e| TransferError::Message(e))
    }

    async fn list(&self, remote: &RemoteTarget) -> Result<Vec<RemoteEntry>, TransferError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Cmd::List {
                dir: remote.path.clone(),
                reply,
            })
            .await
            .map_err(|_| TransferError::Cancelled)?;
        rx.await
            .map_err(|_| TransferError::Cancelled)?
            .map_err(|e| TransferError::Message(e))
    }
}

impl Drop for LibfwTransfer {
    fn drop(&mut self) {
        // Best-effort shutdown; the worker exits when the channel closes.
        let _ = self.tx.try_send(Cmd::Shutdown);
    }
}
