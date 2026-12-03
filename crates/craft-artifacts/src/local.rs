//! Local filesystem artifact store.
//!
//! # Layout
//!
//! ```text
//! <root>/
//!   objects/ab/cd/<sha256>                content-addressed blob (0600)
//!   owners/ab/cd/<sha256>/<artifact-id>   one small JSON registration per artifact id (0600)
//!   tmp/<uuid>.part | <uuid>.marker       staging area for atomic writes
//! ```
//!
//! All directories are created `0700` on unix.
//!
//! * **Atomic writes**: content is streamed into `tmp/`, hashed on the way,
//!   `fsync`ed, then `rename`d into `objects/` (and the parent directory is
//!   `fsync`ed). A crash leaves either nothing visible or a stray file in
//!   `tmp/`, which [`LocalFsArtifactStore::sweep_tmp`] removes.
//! * **Dedup**: if the object already exists the new copy is discarded; the
//!   registration file records the extra owner. Reference counting is *the
//!   number of registration files*: the object is deleted when the last one
//!   goes, with an in-process per-shard lock making "last owner leaves" and
//!   "new owner arrives" mutually exclusive. The database stays the authority
//!   on which ids are live; [`find_orphans`](ArtifactBackend::find_orphans)
//!   reconciles the two.
//! * **Single-writer**: one daemon process owns a store directory. The locks
//!   are in-process; do not point two daemons at the same root.
//! * **Path safety**: paths are built only from [`Sha256Hex`] (64 hex chars)
//!   and [`ArtifactId`] (`art_` + UUID). No caller-supplied string ever
//!   becomes a path component.

use std::collections::HashSet;
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::str::FromStr;
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::ids::ArtifactId;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::fs;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWriteExt, ReadBuf};
use tokio::sync::Mutex;

use crate::ArtifactError;
use crate::backend::{ArtifactBackend, ArtifactReader};
use crate::types::{
    ArtifactRef, ArtifactStat, ByteRange, Compression, DeleteOutcome, GcStats, OrphanArtifact,
    OrphanReport, Owner, PutMeta, Sha256Hex,
};

const SHARD_LOCKS: usize = 256;
const MARKER_VERSION: u32 = 1;

/// Tuning for [`LocalFsArtifactStore`].
#[derive(Debug, Clone)]
pub struct LocalFsConfig {
    /// Largest object accepted. Default 1 GiB.
    pub max_object_size: u64,
    /// Verify content on read: full reads are hashed while streaming and fail
    /// at EOF on mismatch; ranged reads hash the whole object first (cost:
    /// one extra sequential read). Size mismatches are always detected.
    /// Default `true`.
    pub verify_on_read: bool,
    /// Age after which files in `tmp/` are considered abandoned. Default one
    /// hour. Must exceed the longest expected `put`.
    pub tmp_grace: Duration,
    /// I/O chunk size, and therefore the per-`put` memory bound. Default
    /// 64 KiB.
    pub chunk_size: usize,
}

impl Default for LocalFsConfig {
    fn default() -> Self {
        Self {
            max_object_size: 1024 * 1024 * 1024,
            verify_on_read: true,
            tmp_grace: Duration::from_secs(3600),
            chunk_size: 64 * 1024,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Marker {
    version: u32,
    id: ArtifactId,
    sha256: Sha256Hex,
    size: u64,
    content_type: String,
    created_at: DateTime<Utc>,
    #[serde(default)]
    compression: Compression,
    #[serde(default)]
    owner: Option<Owner>,
}

impl Marker {
    fn to_ref(&self) -> ArtifactRef {
        ArtifactRef {
            id: self.id,
            sha256: self.sha256.clone(),
            size: self.size,
            content_type: self.content_type.clone(),
            created_at: self.created_at,
            compression: self.compression,
        }
    }
}

/// Marker error carried inside an `io::Error` by the verifying reader.
#[derive(Debug)]
struct CorruptMarker(String);

impl std::fmt::Display for CorruptMarker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CorruptMarker {}

/// Convert an I/O error from a verifying read into [`ArtifactError`].
pub(crate) fn map_io(e: std::io::Error, hash: &Sha256Hex) -> ArtifactError {
    match e
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<CorruptMarker>())
    {
        Some(c) => ArtifactError::Corrupt {
            sha256: hash.clone(),
            detail: c.0.clone(),
        },
        None => ArtifactError::Io(e),
    }
}

struct VerifyingReader<R> {
    inner: R,
    hasher: Option<Sha256>,
    expected: Sha256Hex,
    expected_size: u64,
    seen: u64,
}

impl<R: AsyncRead + Unpin> AsyncRead for VerifyingReader<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = &mut *self;
        let before = buf.filled().len();
        let had_room = buf.remaining() > 0;
        match Pin::new(&mut this.inner).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                let new = &buf.filled()[before..];
                if new.is_empty() {
                    if !had_room {
                        return Poll::Ready(Ok(()));
                    }
                    if let Some(h) = this.hasher.take() {
                        let actual = Sha256Hex::from_digest(&h.finalize());
                        let detail = if this.seen != this.expected_size {
                            Some(format!(
                                "size mismatch: expected {} bytes, read {}",
                                this.expected_size, this.seen
                            ))
                        } else if actual != this.expected {
                            Some(format!("hash mismatch: content hashes to {actual}"))
                        } else {
                            None
                        };
                        if let Some(d) = detail {
                            return Poll::Ready(Err(std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                CorruptMarker(d),
                            )));
                        }
                    }
                } else if let Some(h) = this.hasher.as_mut() {
                    h.update(new);
                    this.seen += new.len() as u64;
                }
                Poll::Ready(Ok(()))
            }
            other => other,
        }
    }
}

/// Content-addressed artifact store on the local filesystem.
#[derive(Debug)]
pub struct LocalFsArtifactStore {
    root: PathBuf,
    cfg: LocalFsConfig,
    locks: Vec<Mutex<()>>,
}

impl LocalFsArtifactStore {
    /// Open (creating if needed) the store at `root`, and remove abandoned
    /// staging files older than [`LocalFsConfig::tmp_grace`].
    pub async fn open(root: impl Into<PathBuf>, cfg: LocalFsConfig) -> Result<Self, ArtifactError> {
        let store = Self {
            root: root.into(),
            cfg,
            locks: (0..SHARD_LOCKS).map(|_| Mutex::new(())).collect(),
        };
        for d in ["objects", "owners", "tmp"] {
            create_private_dir(&store.root.join(d)).await?;
        }
        store.sweep_tmp(store.cfg.tmp_grace).await?;
        Ok(store)
    }

    /// The store root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn blob_path(&self, h: &Sha256Hex) -> PathBuf {
        let (a, b) = h.shards();
        self.root.join("objects").join(a).join(b).join(h.as_str())
    }

    fn owners_dir(&self, h: &Sha256Hex) -> PathBuf {
        let (a, b) = h.shards();
        self.root.join("owners").join(a).join(b).join(h.as_str())
    }

    fn marker_path(&self, h: &Sha256Hex, id: ArtifactId) -> PathBuf {
        self.owners_dir(h).join(id.to_string())
    }

    fn tmp_path(&self, ext: &str) -> PathBuf {
        self.root
            .join("tmp")
            .join(format!("{}.{ext}", ArtifactId::new()))
    }

    fn lock_for(&self, h: &Sha256Hex) -> &Mutex<()> {
        let idx = h
            .as_str()
            .get(0..2)
            .and_then(|s| usize::from_str_radix(s, 16).ok())
            .unwrap_or(0);
        &self.locks[idx % SHARD_LOCKS]
    }

    /// Remove staging files older than `grace`. Returns how many were removed.
    ///
    /// Files younger than `grace` are never touched, so a concurrent `put` is
    /// safe as long as `grace` exceeds its duration.
    pub async fn sweep_tmp(&self, grace: Duration) -> Result<usize, ArtifactError> {
        let now = SystemTime::now();
        let mut removed = 0;
        for (_, path) in list_dir(&self.root.join("tmp")).await? {
            let age = match fs::metadata(&path).await {
                Ok(m) => m
                    .modified()
                    .ok()
                    .and_then(|t| now.duration_since(t).ok())
                    .unwrap_or(Duration::ZERO),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            if age >= grace {
                match fs::remove_file(&path).await {
                    Ok(()) => removed += 1,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
            }
        }
        Ok(removed)
    }

    async fn stream_to_tmp(
        &self,
        file: &mut fs::File,
        reader: &mut (dyn AsyncRead + Send + Unpin),
        limit: u64,
    ) -> Result<(Sha256Hex, u64), ArtifactError> {
        let mut hasher = Sha256::new();
        let mut size: u64 = 0;
        let mut buf = vec![0u8; self.cfg.chunk_size.max(1)];
        loop {
            let n = reader.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            size += n as u64;
            if size > limit {
                return Err(ArtifactError::TooLarge { limit });
            }
            hasher.update(&buf[..n]);
            file.write_all(&buf[..n]).await?;
        }
        file.flush().await?;
        file.sync_all().await?;
        Ok((Sha256Hex::from_digest(&hasher.finalize()), size))
    }

    async fn read_marker(
        &self,
        h: &Sha256Hex,
        id: ArtifactId,
    ) -> Result<Option<Marker>, ArtifactError> {
        match fs::read(self.marker_path(h, id)).await {
            Ok(bytes) => serde_json::from_slice::<Marker>(&bytes)
                .map(Some)
                .map_err(|e| ArtifactError::Metadata(e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    async fn write_atomic(&self, dest: &Path, bytes: &[u8]) -> Result<(), ArtifactError> {
        let tmp = self.tmp_path("marker");
        let res = async {
            let mut f = create_private_file(&tmp).await?;
            f.write_all(bytes).await?;
            f.flush().await?;
            f.sync_all().await?;
            drop(f);
            fs::rename(&tmp, dest).await?;
            if let Some(parent) = dest.parent() {
                sync_dir(parent).await;
            }
            Ok::<(), ArtifactError>(())
        }
        .await;
        if res.is_err() {
            let _ = fs::remove_file(&tmp).await;
        }
        res
    }

    /// Remove one registration and, if it was the last, the object. Caller
    /// must hold the shard lock.
    async fn remove_registration_locked(
        &self,
        h: &Sha256Hex,
        id: ArtifactId,
    ) -> Result<DeleteOutcome, ArtifactError> {
        let removed = match fs::remove_file(self.marker_path(h, id)).await {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.into()),
        };
        if !removed {
            return Ok(DeleteOutcome {
                registration_removed: false,
                object_removed: false,
            });
        }
        // `remove_dir` only succeeds on an empty directory: it is the atomic
        // "no owner left" test.
        let mut object_removed = false;
        if fs::remove_dir(self.owners_dir(h)).await.is_ok() {
            match fs::remove_file(self.blob_path(h)).await {
                Ok(()) => object_removed = true,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
            self.prune_shards(h).await;
        }
        Ok(DeleteOutcome {
            registration_removed: true,
            object_removed,
        })
    }

    async fn prune_shards(&self, h: &Sha256Hex) {
        let (a, b) = h.shards();
        for base in ["objects", "owners"] {
            let first = self.root.join(base).join(a);
            let _ = fs::remove_dir(first.join(b)).await;
            let _ = fs::remove_dir(&first).await;
        }
    }

    async fn has_owners(&self, h: &Sha256Hex) -> Result<bool, ArtifactError> {
        Ok(!list_dir(&self.owners_dir(h)).await?.is_empty())
    }
}

/// Entries of a directory as `(name, path)`; empty if it does not exist.
/// Non-UTF-8 names are skipped (the store never creates them).
async fn list_dir(dir: &Path) -> Result<Vec<(String, PathBuf)>, ArtifactError> {
    let mut rd = match fs::read_dir(dir).await {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut out = Vec::new();
    while let Some(entry) = rd.next_entry().await? {
        if let Ok(name) = entry.file_name().into_string() {
            out.push((name, entry.path()));
        }
    }
    out.sort();
    Ok(out)
}

async fn create_private_dir(path: &Path) -> Result<(), ArtifactError> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    b.mode(0o700);
    b.create(path).await?;
    Ok(())
}

async fn create_private_file(path: &Path) -> Result<fs::File, ArtifactError> {
    let mut o = fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    o.mode(0o600);
    Ok(o.open(path).await?)
}

/// Best-effort directory fsync (not supported everywhere).
async fn sync_dir(dir: &Path) {
    if let Ok(f) = fs::File::open(dir).await {
        let _ = f.sync_all().await;
    }
}

fn validate_content_type(ct: &str) -> Result<(), ArtifactError> {
    let ok = ct.len() <= 127
        && ct.split_once('/').is_some_and(|(a, b)| {
            !a.is_empty()
                && !b.is_empty()
                && ct.bytes().all(|c| {
                    c.is_ascii_alphanumeric() || matches!(c, b'/' | b'.' | b'+' | b'-' | b'_')
                })
        });
    if ok {
        Ok(())
    } else {
        Err(ArtifactError::InvalidContentType)
    }
}

#[async_trait]
impl ArtifactBackend for LocalFsArtifactStore {
    async fn put(
        &self,
        meta: PutMeta,
        reader: &mut (dyn AsyncRead + Send + Unpin),
    ) -> Result<ArtifactRef, ArtifactError> {
        validate_content_type(&meta.content_type)?;
        let limit = meta.max_size.map_or(self.cfg.max_object_size, |m| {
            m.min(self.cfg.max_object_size)
        });

        // 1. Stream into a private staging file, hashing as we go.
        let tmp = self.tmp_path("part");
        let mut file = create_private_file(&tmp).await?;
        let streamed = self.stream_to_tmp(&mut file, reader, limit).await;
        drop(file);
        let (hash, size) = match streamed {
            Ok(v) => v,
            Err(e) => {
                let _ = fs::remove_file(&tmp).await;
                return Err(e);
            }
        };

        // 2. Publish the object and register the owner under the shard lock.
        let id = meta.id.unwrap_or_default();
        let result = async {
            let _guard = self.lock_for(&hash).lock().await;
            let blob = self.blob_path(&hash);
            let needs_install = match fs::metadata(&blob).await {
                Ok(m) => m.len() != size, // wrong size: replace the damaged copy
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
                Err(e) => return Err(e.into()),
            };
            if needs_install {
                if let Some(parent) = blob.parent() {
                    create_private_dir(parent).await?;
                }
                fs::rename(&tmp, &blob).await?;
                if let Some(parent) = blob.parent() {
                    sync_dir(parent).await;
                }
            } else {
                let _ = fs::remove_file(&tmp).await;
            }

            if let Some(existing) = self.read_marker(&hash, id).await? {
                return Ok(existing.to_ref());
            }
            let marker = Marker {
                version: MARKER_VERSION,
                id,
                sha256: hash.clone(),
                size,
                content_type: meta.content_type.clone(),
                created_at: meta.created_at,
                compression: Compression::None,
                owner: meta.owner,
            };
            let bytes =
                serde_json::to_vec(&marker).map_err(|e| ArtifactError::Metadata(e.to_string()))?;
            create_private_dir(&self.owners_dir(&hash)).await?;
            self.write_atomic(&self.marker_path(&hash, id), &bytes)
                .await?;
            Ok::<ArtifactRef, ArtifactError>(marker.to_ref())
        }
        .await;
        if result.is_err() {
            let _ = fs::remove_file(&tmp).await;
        }
        result
    }

    async fn open(
        &self,
        artifact: &ArtifactRef,
        range: ByteRange,
    ) -> Result<ArtifactReader, ArtifactError> {
        let hash = &artifact.sha256;
        let (offset, len) = range.resolve(artifact.size)?;
        let path = self.blob_path(hash);
        let mut file = match fs::File::open(&path).await {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(ArtifactError::NotFound(hash.clone()));
            }
            Err(e) => return Err(e.into()),
        };
        let actual = file.metadata().await?.len();
        if actual != artifact.size {
            return Err(ArtifactError::Corrupt {
                sha256: hash.clone(),
                detail: format!(
                    "size mismatch: expected {} bytes, found {actual}",
                    artifact.size
                ),
            });
        }
        let full = range.is_full(artifact.size);
        if self.cfg.verify_on_read && !full {
            // A partial read cannot be verified on the fly: hash everything.
            let mut hasher = Sha256::new();
            let mut buf = vec![0u8; self.cfg.chunk_size.max(1)];
            loop {
                let n = file.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            let digest = Sha256Hex::from_digest(&hasher.finalize());
            if &digest != hash {
                return Err(ArtifactError::Corrupt {
                    sha256: hash.clone(),
                    detail: format!("hash mismatch: content hashes to {digest}"),
                });
            }
        }
        file.seek(SeekFrom::Start(offset)).await?;
        let limited = file.take(len);
        if self.cfg.verify_on_read && full {
            Ok(Box::pin(VerifyingReader {
                inner: limited,
                hasher: Some(Sha256::new()),
                expected: hash.clone(),
                expected_size: artifact.size,
                seen: 0,
            }))
        } else {
            Ok(Box::pin(limited))
        }
    }

    async fn stat(&self, artifact: &ArtifactRef) -> Result<ArtifactStat, ArtifactError> {
        let hash = &artifact.sha256;
        let meta = match fs::metadata(self.blob_path(hash)).await {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(ArtifactError::NotFound(hash.clone()));
            }
            Err(e) => return Err(e.into()),
        };
        if meta.len() != artifact.size {
            return Err(ArtifactError::Corrupt {
                sha256: hash.clone(),
                detail: format!(
                    "size mismatch: expected {} bytes, found {}",
                    artifact.size,
                    meta.len()
                ),
            });
        }
        let owner_count = list_dir(&self.owners_dir(hash)).await?.len();
        Ok(ArtifactStat {
            size: meta.len(),
            owner_count,
        })
    }

    async fn exists(&self, artifact: &ArtifactRef) -> Result<bool, ArtifactError> {
        let hash = &artifact.sha256;
        let blob = fs::try_exists(self.blob_path(hash)).await?;
        let marker = fs::try_exists(self.marker_path(hash, artifact.id)).await?;
        Ok(blob && marker)
    }

    async fn delete(&self, artifact: &ArtifactRef) -> Result<DeleteOutcome, ArtifactError> {
        let _guard = self.lock_for(&artifact.sha256).lock().await;
        self.remove_registration_locked(&artifact.sha256, artifact.id)
            .await
    }

    async fn find_orphans(
        &self,
        live: &HashSet<ArtifactId>,
        created_before: DateTime<Utc>,
    ) -> Result<OrphanReport, ArtifactError> {
        let mut report = OrphanReport::default();
        let cutoff_sys = SystemTime::from(created_before);

        // Registrations nobody references.
        for (a, a_path) in list_dir(&self.root.join("owners")).await? {
            for (b, b_path) in list_dir(&a_path).await? {
                for (name, h_path) in list_dir(&b_path).await? {
                    let Ok(hash) = Sha256Hex::parse(&name) else {
                        continue;
                    };
                    if hash.shards() != (a.as_str(), b.as_str()) {
                        continue;
                    }
                    for (file, m_path) in list_dir(&h_path).await? {
                        let Ok(id) = ArtifactId::from_str(&file) else {
                            continue;
                        };
                        if live.contains(&id) {
                            continue;
                        }
                        let created = match fs::read(&m_path).await {
                            Ok(bytes) => match serde_json::from_slice::<Marker>(&bytes) {
                                Ok(m) => Some(m.created_at),
                                Err(_) => None,
                            },
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                            Err(e) => return Err(e.into()),
                        };
                        let old_enough = match created {
                            Some(c) => c < created_before,
                            // Unreadable registration: fall back to file age.
                            None => fs::metadata(&m_path)
                                .await?
                                .modified()
                                .is_ok_and(|t| t < cutoff_sys),
                        };
                        if old_enough {
                            report.artifacts.push(OrphanArtifact {
                                id,
                                sha256: hash.clone(),
                            });
                        }
                    }
                }
            }
        }

        // Objects nobody registered (crash between publish and register).
        for (a, a_path) in list_dir(&self.root.join("objects")).await? {
            for (b, b_path) in list_dir(&a_path).await? {
                for (name, blob_path) in list_dir(&b_path).await? {
                    let Ok(hash) = Sha256Hex::parse(&name) else {
                        continue;
                    };
                    if hash.shards() != (a.as_str(), b.as_str()) {
                        continue;
                    }
                    if self.has_owners(&hash).await? {
                        continue;
                    }
                    let old = fs::metadata(&blob_path)
                        .await?
                        .modified()
                        .is_ok_and(|t| t < cutoff_sys);
                    if old {
                        report.unowned_objects.push(hash);
                    }
                }
            }
        }
        report.artifacts.sort();
        report.unowned_objects.sort();
        Ok(report)
    }

    async fn remove_orphans(&self, report: &OrphanReport) -> Result<GcStats, ArtifactError> {
        let mut stats = GcStats::default();
        for orphan in &report.artifacts {
            let _guard = self.lock_for(&orphan.sha256).lock().await;
            let out = self
                .remove_registration_locked(&orphan.sha256, orphan.id)
                .await?;
            stats.registrations_removed += usize::from(out.registration_removed);
            stats.objects_removed += usize::from(out.object_removed);
        }
        for hash in &report.unowned_objects {
            let _guard = self.lock_for(hash).lock().await;
            // Re-check under the lock: someone may have registered it since.
            if self.has_owners(hash).await? {
                continue;
            }
            match fs::remove_file(self.blob_path(hash)).await {
                Ok(()) => {
                    stats.objects_removed += 1;
                    let _ = fs::remove_dir(self.owners_dir(hash)).await;
                    self.prune_shards(hash).await;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(stats)
    }
}
