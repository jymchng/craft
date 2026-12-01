//! Unix domain socket transport: newline-delimited JSON-RPC.
//!
//! Access control is the filesystem plus the kernel:
//!
//! * the socket's parent directory must be owned by the daemon user and not
//!   accessible to group or others (mode `0700`-like); it is created `0700`
//!   when missing;
//! * the socket file is `0600`;
//! * every accepted connection's peer uid (`SO_PEERCRED` through
//!   `UnixStream::peer_cred`) must equal the owner uid, otherwise the
//!   connection is dropped without a byte being read;
//! * a path that already holds a socket is reused only when nothing accepts
//!   connections on it (stale); a live server or a non-socket file is never
//!   touched;
//! * the socket file is removed on shutdown.

use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use craft_protocol::capabilities::Transport;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};

use super::TransportEnv;
use crate::config::UnixConfig;
use crate::connection::{
    CloseReason, ConnectionCtx, FrameReader, FrameWriter, PeerInfo, ReadEvent, outbound_channel,
    supervisor::spawn_supervisor,
};
use crate::error::ServerError;

/// A bound unix listener and what is needed to clean it up.
#[derive(Debug)]
pub(crate) struct BoundUnix {
    pub listener: UnixListener,
    pub path: PathBuf,
    pub owner_uid: u32,
}

/// Validates the socket location and binds the listener.
pub(crate) async fn bind(config: &UnixConfig) -> Result<BoundUnix, ServerError> {
    let path = config.path.clone();
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| {
            ServerError::Socket(format!("`{}` has no parent directory", path.display()))
        })?
        .to_owned();
    let own_uid = prepare_parent(&parent)?;
    let owner_uid = config.owner_uid.unwrap_or(own_uid);
    remove_stale(&path).await?;
    let listener = UnixListener::bind(&path).map_err(|source| ServerError::Bind {
        what: path.display().to_string(),
        source,
    })?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).map_err(|e| {
        ServerError::Socket(format!(
            "cannot restrict `{}` to mode 0600: {e}",
            path.display()
        ))
    })?;
    Ok(BoundUnix {
        listener,
        path,
        owner_uid,
    })
}

/// Ensures the parent directory exists privately and is safe; returns the
/// uid that owns it (the daemon's uid).
fn prepare_parent(parent: &Path) -> Result<u32, ServerError> {
    if !parent.exists() {
        std::fs::create_dir_all(parent)?;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
    }
    let meta = std::fs::metadata(parent)?;
    if !meta.is_dir() {
        return Err(ServerError::Socket(format!(
            "`{}` is not a directory",
            parent.display()
        )));
    }
    let mode = meta.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Err(ServerError::Socket(format!(
            "directory `{}` has mode {mode:04o}: it must not be accessible to group or others (use 0700)",
            parent.display()
        )));
    }
    // The directory must belong to whoever runs the daemon: a probe file we
    // create inside it reveals our own uid without any unsafe call.
    let probe = parent.join(format!(".craft-probe-{}", uuid::Uuid::new_v4().simple()));
    let own_uid = {
        let file = std::fs::File::create(&probe)?;
        let uid = file.metadata()?.uid();
        drop(file);
        let _ = std::fs::remove_file(&probe);
        uid
    };
    if meta.uid() != own_uid {
        return Err(ServerError::Socket(format!(
            "directory `{}` is owned by uid {} but the daemon runs as uid {own_uid}",
            parent.display(),
            meta.uid()
        )));
    }
    Ok(own_uid)
}

/// Removes a leftover socket file when no server answers on it.
async fn remove_stale(path: &Path) -> Result<(), ServerError> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if !meta.file_type().is_socket() {
        return Err(ServerError::Socket(format!(
            "`{}` exists and is not a socket; refusing to replace it",
            path.display()
        )));
    }
    match UnixStream::connect(path).await {
        Ok(_) => Err(ServerError::Socket(format!(
            "`{}` is in use by a running server",
            path.display()
        ))),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
            ) =>
        {
            std::fs::remove_file(path)?;
            Ok(())
        }
        Err(e) => Err(ServerError::Socket(format!(
            "cannot probe `{}`: {e}",
            path.display()
        ))),
    }
}

/// Accept loop. Returns when `env.accept` is cancelled.
pub(crate) async fn accept_loop(env: TransportEnv, bound: BoundUnix) {
    loop {
        let (stream, _) = tokio::select! {
            () = env.accept.cancelled() => break,
            r = bound.listener.accept() => match r {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!(component = "server", error = %e, "unix accept failed");
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    continue;
                }
            },
        };
        admit(&env, stream, bound.owner_uid);
    }
}

fn admit(env: &TransportEnv, stream: UnixStream, owner_uid: u32) {
    let shared = &env.shared;
    let peer = match stream.peer_cred() {
        Ok(cred) if cred.uid() == owner_uid => PeerInfo {
            description: format!("uid={}", cred.uid()),
            uid: Some(cred.uid()),
            local_owner_eligible: true,
        },
        Ok(cred) => {
            shared
                .audit
                .failure("unix", &format!("uid={}", cred.uid()), "peer_uid_mismatch");
            shared.metrics.auth_failure("peer_uid_mismatch");
            return;
        }
        Err(_) => {
            shared
                .audit
                .failure("unix", "unknown", "peer_credentials_unavailable");
            shared.metrics.auth_failure("peer_credentials_unavailable");
            return;
        }
    };
    let limits = &shared.config.limits;
    let (outbound, outbound_rx) =
        outbound_channel(limits.outbound_queue_messages, limits.outbound_queue_bytes);
    let ctx = ConnectionCtx::new(
        Transport::UnixSocket,
        true,
        peer,
        limits,
        outbound,
        tokio_util::sync::CancellationToken::new(),
    );
    if !shared.connections.try_track(&ctx) {
        return;
    }
    let (read, write) = stream.into_split();
    let reader = LineReader::new(read, limits.max_frame_bytes);
    let writer = LineWriter { write };
    spawn_supervisor(
        shared,
        env.dispatcher.clone(),
        ctx,
        outbound_rx,
        reader,
        writer,
    );
}

/// Removes the socket file (shutdown).
pub(crate) fn cleanup(path: &Path) {
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(component = "server", error = %e, "could not remove the unix socket file");
    }
}

pub(crate) struct LineReader {
    reader: BufReader<OwnedReadHalf>,
    buf: Vec<u8>,
    max: usize,
}

impl LineReader {
    pub(crate) fn new(read: OwnedReadHalf, max: usize) -> Self {
        Self {
            reader: BufReader::with_capacity(16 * 1024, read),
            buf: Vec::new(),
            max,
        }
    }
}

#[async_trait]
impl FrameReader for LineReader {
    async fn next(&mut self) -> ReadEvent {
        loop {
            let chunk = match self.reader.fill_buf().await {
                Ok([]) => return ReadEvent::Closed,
                Ok(c) => c,
                Err(e) => return ReadEvent::Failed(e.to_string()),
            };
            if let Some(pos) = chunk.iter().position(|b| *b == b'\n') {
                if self.buf.len() + pos > self.max {
                    self.reader.consume(pos + 1);
                    self.buf.clear();
                    return ReadEvent::TooLarge;
                }
                self.buf.extend_from_slice(&chunk[..pos]);
                self.reader.consume(pos + 1);
                let mut line = std::mem::take(&mut self.buf);
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if line.iter().all(u8::is_ascii_whitespace) {
                    continue;
                }
                return match String::from_utf8(line) {
                    Ok(s) => ReadEvent::Text(s),
                    Err(_) => ReadEvent::InvalidUtf8,
                };
            }
            let n = chunk.len();
            if self.buf.len() + n > self.max {
                self.buf.clear();
                return ReadEvent::TooLarge;
            }
            self.buf.extend_from_slice(chunk);
            self.reader.consume(n);
        }
    }
}

pub(crate) struct LineWriter {
    write: OwnedWriteHalf,
}

#[async_trait]
impl FrameWriter for LineWriter {
    async fn write(&mut self, text: String) -> io::Result<()> {
        // A serialized JSON-RPC message never contains a raw newline (JSON
        // escapes control characters), which is what makes the framing safe.
        debug_assert!(!text.contains('\n'));
        let mut line = text.into_bytes();
        line.push(b'\n');
        self.write.write_all(&line).await?;
        self.write.flush().await
    }

    async fn close(&mut self, _reason: &CloseReason) {
        let _ = self.write.shutdown().await;
    }
}
