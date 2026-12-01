//! Behaviour of the local filesystem artifact store.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use craft_artifacts::{
    ArtifactBackend, ArtifactError, ArtifactRef, ByteRange, LocalFsArtifactStore, LocalFsConfig,
    Owner, PutMeta, RedactionPolicy, Sha256Hex, put_with_policy,
};
use craft_domain::clock::test_epoch;
use craft_domain::ids::{ArtifactId, SessionId};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncReadExt, ReadBuf};

fn now() -> DateTime<Utc> {
    test_epoch()
}

fn meta() -> PutMeta {
    PutMeta::new("text/plain", now())
}

async fn open(dir: &TempDir) -> LocalFsArtifactStore {
    LocalFsArtifactStore::open(dir.path().join("store"), LocalFsConfig::default())
        .await
        .unwrap()
}

async fn open_with(dir: &TempDir, cfg: LocalFsConfig) -> LocalFsArtifactStore {
    LocalFsArtifactStore::open(dir.path().join("store"), cfg)
        .await
        .unwrap()
}

fn walk(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p.clone());
            }
            out.push(p);
        }
    }
    out.sort();
    out
}

fn files(root: &Path) -> Vec<PathBuf> {
    walk(root).into_iter().filter(|p| p.is_file()).collect()
}

fn sha(bytes: &[u8]) -> Sha256Hex {
    Sha256Hex::from_digest(&Sha256::digest(bytes))
}

/// Deterministic generator that records how big a read it was asked for.
struct GenReader {
    total: Option<u64>,
    produced: Arc<AtomicUsize>,
    max_request: Arc<AtomicUsize>,
    stall_after: Option<u64>,
    pos: u64,
}

impl GenReader {
    fn new(total: Option<u64>) -> Self {
        Self {
            total,
            produced: Arc::new(AtomicUsize::new(0)),
            max_request: Arc::new(AtomicUsize::new(0)),
            stall_after: None,
            pos: 0,
        }
    }
}

fn pattern(pos: u64) -> u8 {
    (pos % 251) as u8
}

impl AsyncRead for GenReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        self.max_request
            .fetch_max(buf.remaining(), Ordering::SeqCst);
        if self.stall_after.is_some_and(|s| self.pos >= s) {
            return Poll::Pending;
        }
        let mut n = buf.remaining().min(16 * 1024) as u64;
        if let Some(t) = self.total {
            n = n.min(t - self.pos);
        }
        if let Some(s) = self.stall_after {
            n = n.min(s - self.pos);
        }
        let start = self.pos;
        let chunk: Vec<u8> = (0..n).map(|i| pattern(start + i)).collect();
        buf.put_slice(&chunk);
        self.pos += n;
        self.produced.fetch_add(n as usize, Ordering::SeqCst);
        Poll::Ready(Ok(()))
    }
}

// ------------------------------------------------------------------ basics

#[tokio::test]
async fn put_get_roundtrip_and_reference_contents() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let data = b"hello artifact\n".to_vec();
    let sid = SessionId::new();
    let r = store
        .put_bytes(
            meta().with_owner(Owner {
                session_id: sid,
                turn_id: None,
            }),
            &data,
        )
        .await
        .unwrap();
    assert_eq!(r.sha256, sha(&data));
    assert_eq!(r.size, data.len() as u64);
    assert_eq!(r.content_type, "text/plain");
    assert_eq!(r.created_at, now());
    assert_eq!(store.read(&r, ByteRange::FULL).await.unwrap(), data);
    assert!(store.exists(&r).await.unwrap());
    let st = store.stat(&r).await.unwrap();
    assert_eq!((st.size, st.owner_count), (data.len() as u64, 1));
    // The storage key is a valid domain storage key.
    let key = r.storage_key();
    assert!(key.starts_with(&format!(
        "{}/{}/",
        &r.sha256.as_str()[..2],
        &r.sha256.as_str()[2..4]
    )));
    craft_domain::entities::Artifact::new(
        sid,
        "a.txt",
        "text/plain",
        r.size,
        Some(r.sha256.to_string()),
        key,
        now(),
    )
    .unwrap();
    // The reference round-trips as JSON.
    let json = serde_json::to_string(&r).unwrap();
    assert_eq!(serde_json::from_str::<ArtifactRef>(&json).unwrap(), r);
}

#[tokio::test]
async fn empty_content_is_valid() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let r = store.put_bytes(meta(), b"").await.unwrap();
    assert_eq!(r.size, 0);
    assert_eq!(
        store.read(&r, ByteRange::FULL).await.unwrap(),
        Vec::<u8>::new()
    );
    assert_eq!(
        r.sha256.as_str(),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[tokio::test]
async fn same_id_is_idempotent_and_ids_can_be_chosen() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let id = ArtifactId::new();
    let a = store.put_bytes(meta().with_id(id), b"x").await.unwrap();
    let b = store.put_bytes(meta().with_id(id), b"x").await.unwrap();
    assert_eq!(a, b);
    assert_eq!(a.id, id);
    assert_eq!(store.stat(&a).await.unwrap().owner_count, 1);
}

#[tokio::test]
async fn content_type_is_validated() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let long = "a/".repeat(100);
    for bad in [
        "",
        "text",
        "text/",
        "/plain",
        "text/plain\n../x",
        "text/pl ain",
        "a/b/c;x",
        long.as_str(),
    ] {
        let r = store.put_bytes(PutMeta::new(bad, now()), b"x").await;
        assert!(
            matches!(r, Err(ArtifactError::InvalidContentType)),
            "{bad:?}"
        );
    }
    assert!(files(store.root()).is_empty());
}

// -------------------------------------------------------- dedup & deletion

#[tokio::test]
async fn identical_content_is_stored_once_and_deleted_with_its_last_owner() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let a = store.put_bytes(meta(), b"shared").await.unwrap();
    let b = store
        .put_bytes(PutMeta::new("application/octet-stream", now()), b"shared")
        .await
        .unwrap();
    assert_ne!(a.id, b.id);
    assert_eq!(a.sha256, b.sha256);
    assert_eq!(b.content_type, "application/octet-stream");
    let blobs: Vec<_> = files(&store.root().join("objects"));
    assert_eq!(blobs.len(), 1, "one object for two artifacts");
    assert_eq!(store.stat(&a).await.unwrap().owner_count, 2);

    let first = store.delete(&a).await.unwrap();
    assert!(first.registration_removed && !first.object_removed);
    assert!(!store.exists(&a).await.unwrap());
    assert_eq!(store.read(&b, ByteRange::FULL).await.unwrap(), b"shared");

    let second = store.delete(&b).await.unwrap();
    assert!(second.registration_removed && second.object_removed);
    assert!(files(store.root()).is_empty(), "{:?}", files(store.root()));
    assert!(matches!(
        store.read(&b, ByteRange::FULL).await,
        Err(ArtifactError::NotFound(_))
    ));
    // Idempotent.
    let again = store.delete(&b).await.unwrap();
    assert!(!again.registration_removed && !again.object_removed);
}

#[tokio::test]
async fn deleting_an_unknown_artifact_never_removes_someone_elses_object() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let real = store.put_bytes(meta(), b"keep me").await.unwrap();
    let ghost = ArtifactRef {
        id: ArtifactId::new(),
        ..real.clone()
    };
    let out = store.delete(&ghost).await.unwrap();
    assert!(!out.registration_removed && !out.object_removed);
    assert_eq!(
        store.read(&real, ByteRange::FULL).await.unwrap(),
        b"keep me"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_identical_puts_share_one_object() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(open(&dir).await);
    let payload = vec![7u8; 300_000];
    let mut tasks = Vec::new();
    for _ in 0..16 {
        let store = store.clone();
        let payload = payload.clone();
        tasks.push(tokio::spawn(async move {
            store.put_bytes(meta(), &payload).await
        }));
    }
    let mut refs = Vec::new();
    for t in tasks {
        refs.push(t.await.unwrap().unwrap());
    }
    assert!(refs.iter().all(|r| r.sha256 == refs[0].sha256));
    let ids: HashSet<_> = refs.iter().map(|r| r.id).collect();
    assert_eq!(ids.len(), 16);
    assert_eq!(files(&store.root().join("objects")).len(), 1);
    assert_eq!(files(&store.root().join("owners")).len(), 16);
    assert!(
        files(&store.root().join("tmp")).is_empty(),
        "staging files cleaned up"
    );
    assert_eq!(store.stat(&refs[0]).await.unwrap().owner_count, 16);
    for r in &refs {
        assert_eq!(store.read(r, ByteRange::FULL).await.unwrap(), payload);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_put_and_delete_of_the_same_content_stay_consistent() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(open(&dir).await);
    // A permanent owner keeps the object alive; churners add and remove.
    let keeper = store.put_bytes(meta(), b"churn").await.unwrap();
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let store = store.clone();
        tasks.push(tokio::spawn(async move {
            for _ in 0..25 {
                let r = store.put_bytes(meta(), b"churn").await.unwrap();
                assert_eq!(store.read(&r, ByteRange::FULL).await.unwrap(), b"churn");
                store.delete(&r).await.unwrap();
            }
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    assert_eq!(
        store.read(&keeper, ByteRange::FULL).await.unwrap(),
        b"churn"
    );
    assert_eq!(store.stat(&keeper).await.unwrap().owner_count, 1);

    // Without the keeper, churn may remove the object between put and read;
    // what must never happen is a registration pointing at a missing object.
    store.delete(&keeper).await.unwrap();
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let store = store.clone();
        tasks.push(tokio::spawn(async move {
            for _ in 0..25 {
                let r = store.put_bytes(meta(), b"churn2").await.unwrap();
                // Registered => object exists, until *we* delete.
                assert!(store.exists(&r).await.unwrap());
                store.delete(&r).await.unwrap();
            }
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    assert!(files(store.root()).is_empty(), "{:?}", files(store.root()));
}

// ---------------------------------------------------------------- streaming

#[tokio::test]
async fn large_payload_streams_in_bounded_chunks() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let total: u64 = 4 * 1024 * 1024;
    let mut reader = GenReader::new(Some(total));
    let max_request = reader.max_request.clone();
    let r = store.put(meta(), &mut reader).await.unwrap();
    assert_eq!(r.size, total);

    // The store never asked the source for more than one I/O chunk at a time,
    // so memory use is independent of payload size.
    let cfg = LocalFsConfig::default();
    assert!(
        max_request.load(Ordering::SeqCst) <= cfg.chunk_size,
        "asked for {} bytes at once",
        max_request.load(Ordering::SeqCst)
    );

    // Independent hash of the same stream.
    let mut h = Sha256::new();
    let mut pos = 0u64;
    while pos < total {
        let n = (total - pos).min(64 * 1024);
        let chunk: Vec<u8> = (0..n).map(|i| pattern(pos + i)).collect();
        h.update(&chunk);
        pos += n;
    }
    assert_eq!(r.sha256, Sha256Hex::from_digest(&h.finalize()));

    // Reading it back streams too.
    let mut rd = store.open(&r, ByteRange::FULL).await.unwrap();
    let mut buf = vec![0u8; 100_000];
    let mut got = 0u64;
    loop {
        let n = rd.read(&mut buf).await.unwrap();
        if n == 0 {
            break;
        }
        for (i, b) in buf[..n].iter().enumerate() {
            assert_eq!(*b, pattern(got + i as u64));
        }
        got += n as u64;
    }
    assert_eq!(got, total);
    // Inline reads are capped; larger objects must be streamed.
    let huge = ArtifactRef {
        size: craft_artifacts::MAX_INLINE_READ + 1,
        ..r.clone()
    };
    assert!(matches!(
        store.read(&huge, ByteRange::FULL).await,
        Err(ArtifactError::TooLarge { .. })
    ));
}

#[tokio::test]
async fn size_limit_aborts_early_and_leaves_nothing_behind() {
    let dir = TempDir::new().unwrap();
    let store = open_with(
        &dir,
        LocalFsConfig {
            max_object_size: 1024 * 1024,
            ..LocalFsConfig::default()
        },
    )
    .await;
    // An endless source: only a limit can stop it.
    let mut reader = GenReader::new(None);
    let produced = reader.produced.clone();
    let r = store.put(meta(), &mut reader).await;
    assert!(
        matches!(r, Err(ArtifactError::TooLarge { limit }) if limit == 1024 * 1024),
        "{r:?}"
    );
    assert!(produced.load(Ordering::SeqCst) <= 1024 * 1024 + 64 * 1024);
    assert!(files(store.root()).is_empty(), "{:?}", files(store.root()));

    // Per-call cap is honoured too, the smaller limit wins.
    let r = store.put_bytes(meta().with_max_size(10), &[0u8; 11]).await;
    assert!(matches!(r, Err(ArtifactError::TooLarge { limit: 10 })));
    assert!(
        store
            .put_bytes(meta().with_max_size(10), &[0u8; 10])
            .await
            .is_ok()
    );
    let r = store
        .put_bytes(meta().with_max_size(u64::MAX), &vec![0u8; 1024 * 1024 + 1])
        .await;
    assert!(matches!(r, Err(ArtifactError::TooLarge { .. })));
}

// --------------------------------------------------------------- corruption

fn blob_of(store: &LocalFsArtifactStore, r: &ArtifactRef) -> PathBuf {
    store.root().join("objects").join(r.sha256.storage_key())
}

#[tokio::test]
async fn corrupted_content_is_detected_on_read() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let data: Vec<u8> = (0..10_000u32).map(|i| (i % 256) as u8).collect();
    let r = store.put_bytes(meta(), &data).await.unwrap();
    let path = blob_of(&store, &r);
    let mut bad = data.clone();
    bad[5000] ^= 0xff;
    std::fs::write(&path, &bad).unwrap();

    // Full read: detected at EOF.
    let err = store.read(&r, ByteRange::FULL).await.unwrap_err();
    assert!(
        matches!(err, ArtifactError::Corrupt { ref sha256, .. } if *sha256 == r.sha256),
        "{err:?}"
    );
    // Streaming read: the final read fails.
    let mut rd = store.open(&r, ByteRange::FULL).await.unwrap();
    let mut sink = Vec::new();
    assert!(rd.read_to_end(&mut sink).await.is_err());
    // Ranged read (even of an undamaged region) verifies the whole object.
    let err = store.read(&r, ByteRange::new(0, 10)).await.unwrap_err();
    assert!(matches!(err, ArtifactError::Corrupt { .. }), "{err:?}");
}

#[tokio::test]
async fn verification_can_be_disabled_but_size_damage_is_always_caught() {
    let dir = TempDir::new().unwrap();
    let store = open_with(
        &dir,
        LocalFsConfig {
            verify_on_read: false,
            ..LocalFsConfig::default()
        },
    )
    .await;
    let r = store.put_bytes(meta(), b"0123456789").await.unwrap();
    let path = blob_of(&store, &r);
    std::fs::write(&path, b"0123456780").unwrap();
    assert_eq!(
        store.read(&r, ByteRange::FULL).await.unwrap(),
        b"0123456780"
    );
    std::fs::write(&path, b"01234").unwrap();
    assert!(matches!(
        store.read(&r, ByteRange::FULL).await,
        Err(ArtifactError::Corrupt { .. })
    ));
    assert!(matches!(
        store.stat(&r).await,
        Err(ArtifactError::Corrupt { .. })
    ));
    std::fs::write(&path, b"0123456789xx").unwrap();
    assert!(matches!(
        store.read(&r, ByteRange::new(0, 1)).await,
        Err(ArtifactError::Corrupt { .. })
    ));
}

#[tokio::test]
async fn damaged_object_is_replaced_by_the_next_put_of_good_content() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let r = store.put_bytes(meta(), b"precious").await.unwrap();
    std::fs::write(blob_of(&store, &r), b"pre").unwrap();
    assert!(store.read(&r, ByteRange::FULL).await.is_err());
    let again = store.put_bytes(meta(), b"precious").await.unwrap();
    assert_eq!(
        store.read(&again, ByteRange::FULL).await.unwrap(),
        b"precious"
    );
    assert_eq!(store.read(&r, ByteRange::FULL).await.unwrap(), b"precious");
}

#[tokio::test]
async fn missing_object_is_not_found() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let r = store.put_bytes(meta(), b"x").await.unwrap();
    std::fs::remove_file(blob_of(&store, &r)).unwrap();
    assert!(matches!(
        store.read(&r, ByteRange::FULL).await,
        Err(ArtifactError::NotFound(_))
    ));
    assert!(matches!(
        store.stat(&r).await,
        Err(ArtifactError::NotFound(_))
    ));
    assert!(!store.exists(&r).await.unwrap());
}

// ----------------------------------------------------------------- traversal

#[tokio::test]
async fn crafted_references_cannot_reach_outside_the_store() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let outside = dir.path().join("secret.txt");
    std::fs::write(&outside, b"top secret").unwrap();
    let real = store.put_bytes(meta(), b"x").await.unwrap();

    // A reference can only be built from a valid hash; every attempt to smuggle
    // a path in fails at the type boundary.
    let attacks = [
        "../secret.txt",
        "../../secret.txt",
        "..%2fsecret.txt",
        "/etc/passwd",
        "ab/cd/../../../secret.txt",
        "..\\secret.txt",
        "\0",
        "",
    ];
    for a in attacks {
        assert!(Sha256Hex::parse(a).is_err(), "{a:?}");
        let mut json = serde_json::to_value(&real).unwrap();
        json["sha256"] = serde_json::Value::String(a.to_owned());
        assert!(
            serde_json::from_value::<ArtifactRef>(json).is_err(),
            "{a:?}"
        );
    }
    // Padding an attack out to 64 characters does not help either.
    let padded = format!("../secret.txt{}", "a".repeat(51));
    assert_eq!(padded.len(), 64);
    assert!(Sha256Hex::parse(&padded).is_err());
    // Attempts through the hash of different case or Unicode lookalikes.
    assert!(Sha256Hex::parse(&"A".repeat(64)).is_err());
    assert!(Sha256Hex::parse(&"٠".repeat(32)).is_err());

    // Nothing outside the store was touched, and everything inside is under root.
    assert_eq!(std::fs::read(&outside).unwrap(), b"top secret");
    for p in walk(store.root()) {
        assert!(p.starts_with(store.root()), "{p:?}");
    }
    // A store must not follow a symlinked shard directory out of the root
    // when asked for something that does not exist inside it.
    let ghost = ArtifactRef {
        sha256: sha(b"never stored"),
        ..real
    };
    assert!(matches!(
        store.read(&ghost, ByteRange::FULL).await,
        Err(ArtifactError::NotFound(_))
    ));
}

// ------------------------------------------------------------------- ranges

#[tokio::test]
async fn range_reads() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let data: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
    let r = store.put_bytes(meta(), &data).await.unwrap();
    let read = |range| store.read(&r, range);
    assert_eq!(read(ByteRange::new(0, 10)).await.unwrap(), &data[..10]);
    assert_eq!(
        read(ByteRange::new(100, 50)).await.unwrap(),
        &data[100..150]
    );
    assert_eq!(
        read(ByteRange::from_offset(990)).await.unwrap(),
        &data[990..]
    );
    assert_eq!(
        read(ByteRange::new(1000, 0)).await.unwrap(),
        Vec::<u8>::new()
    );
    assert_eq!(
        read(ByteRange::from_offset(1000)).await.unwrap(),
        Vec::<u8>::new()
    );
    assert_eq!(read(ByteRange::new(0, 1000)).await.unwrap(), data);
    for bad in [
        ByteRange::new(0, 1001),
        ByteRange::new(999, 2),
        ByteRange::from_offset(1001),
        ByteRange::new(u64::MAX, 1),
        ByteRange::new(1, u64::MAX),
    ] {
        assert!(
            matches!(read(bad).await, Err(ArtifactError::RangeOutOfBounds { .. })),
            "{bad:?}"
        );
    }
    // Streaming ranges.
    let mut rd = store.open(&r, ByteRange::new(10, 20)).await.unwrap();
    let mut got = Vec::new();
    rd.read_to_end(&mut got).await.unwrap();
    assert_eq!(got, &data[10..30]);
}

// ------------------------------------------------------------------ orphans

#[tokio::test]
async fn orphan_detection_and_sweep() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let keep = store.put_bytes(meta(), b"keep").await.unwrap();
    let shared_live = store.put_bytes(meta(), b"shared").await.unwrap();
    let shared_dead = store.put_bytes(meta(), b"shared").await.unwrap();
    let dead = store.put_bytes(meta(), b"dead").await.unwrap();
    let live: HashSet<ArtifactId> = [keep.id, shared_live.id].into_iter().collect();

    // Grace period: nothing created at/after the cutoff is an orphan.
    let report = store.find_orphans(&live, now()).await.unwrap();
    assert!(report.is_empty(), "{report:?}");

    let cutoff = now() + ChronoDuration::hours(1);
    let report = store.find_orphans(&live, cutoff).await.unwrap();
    let ids: HashSet<_> = report.artifacts.iter().map(|o| o.id).collect();
    assert_eq!(ids, [shared_dead.id, dead.id].into_iter().collect());
    assert!(report.unowned_objects.is_empty());

    let stats = store.remove_orphans(&report).await.unwrap();
    assert_eq!(stats.registrations_removed, 2);
    assert_eq!(
        stats.objects_removed, 1,
        "only `dead` content goes; `shared` still has a live owner"
    );
    assert!(store.exists(&keep).await.unwrap());
    assert_eq!(
        store.read(&shared_live, ByteRange::FULL).await.unwrap(),
        b"shared"
    );
    assert!(!store.exists(&dead).await.unwrap());
    assert!(!store.exists(&shared_dead).await.unwrap());

    // A second sweep finds nothing and removing a stale report is harmless.
    assert!(store.find_orphans(&live, cutoff).await.unwrap().is_empty());
    assert_eq!(
        store
            .remove_orphans(&report)
            .await
            .unwrap()
            .registrations_removed,
        0
    );
}

#[tokio::test]
async fn remove_orphans_rechecks_before_deleting() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let a = store.put_bytes(meta(), b"data").await.unwrap();
    let report = store
        .find_orphans(&HashSet::new(), now() + ChronoDuration::hours(1))
        .await
        .unwrap();
    assert_eq!(report.artifacts.len(), 1);
    // Between the scan and the sweep a new owner registers the same content.
    let b = store.put_bytes(meta(), b"data").await.unwrap();
    let stats = store.remove_orphans(&report).await.unwrap();
    assert_eq!(stats.registrations_removed, 1);
    assert_eq!(stats.objects_removed, 0, "the new owner keeps the object");
    assert_eq!(store.read(&b, ByteRange::FULL).await.unwrap(), b"data");
    assert!(!store.exists(&a).await.unwrap());
}

// -------------------------------------------------------------- permissions

#[cfg(unix)]
#[tokio::test]
async fn files_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    store.put_bytes(meta(), b"private").await.unwrap();
    for p in walk(store.root()) {
        let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        if p.is_dir() {
            assert_eq!(mode, 0o700, "{p:?}");
        } else {
            assert_eq!(mode, 0o600, "{p:?}");
        }
    }
}

// -------------------------------------------------------------------- crash

#[tokio::test]
async fn abandoned_staging_files_are_ignored_and_cleaned() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    // Simulate a crash mid-upload: a partial staging file.
    let stray = store.root().join("tmp").join("art_crashed.part");
    std::fs::write(&stray, b"partial garbage").unwrap();
    // It is not an object, an owner, or an orphan.
    let report = store
        .find_orphans(&HashSet::new(), now() + ChronoDuration::hours(1))
        .await
        .unwrap();
    assert!(report.is_empty());
    let r = store.put_bytes(meta(), b"real").await.unwrap();
    assert_eq!(store.read(&r, ByteRange::FULL).await.unwrap(), b"real");
    // A young staging file survives a sweep with the default grace ...
    assert_eq!(store.sweep_tmp(Duration::from_secs(3600)).await.unwrap(), 0);
    assert!(stray.exists());
    // ... and reopening with no grace removes it (daemon restart).
    drop(store);
    let store = open_with(
        &dir,
        LocalFsConfig {
            tmp_grace: Duration::ZERO,
            ..LocalFsConfig::default()
        },
    )
    .await;
    assert!(!stray.exists());
    assert_eq!(store.read(&r, ByteRange::FULL).await.unwrap(), b"real");
}

#[tokio::test]
async fn cancelled_put_leaves_no_visible_object() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let mut reader = GenReader::new(None);
    reader.stall_after = Some(100_000);
    // The source stalls forever; the caller gives up and drops the future.
    let r = tokio::time::timeout(Duration::from_millis(100), store.put(meta(), &mut reader)).await;
    assert!(r.is_err(), "put should still be waiting for data");
    assert!(files(&store.root().join("objects")).is_empty());
    assert!(files(&store.root().join("owners")).is_empty());
    assert_eq!(
        files(&store.root().join("tmp")).len(),
        1,
        "partial staging file left behind"
    );
    let removed = store.sweep_tmp(Duration::ZERO).await.unwrap();
    assert_eq!(removed, 1);
    assert!(files(store.root()).is_empty());
}

#[tokio::test]
async fn crash_between_publishing_and_registering_is_collected_as_unowned() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    // Install an object without a registration, as a crash would.
    let h = sha(b"unregistered");
    let path = store.root().join("objects").join(h.storage_key());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"unregistered").unwrap();
    // Too young: left alone.
    assert!(
        store
            .find_orphans(&HashSet::new(), now() - ChronoDuration::days(365))
            .await
            .unwrap()
            .is_empty()
    );
    let report = store
        .find_orphans(&HashSet::new(), now() + ChronoDuration::days(365 * 100))
        .await
        .unwrap();
    assert_eq!(report.unowned_objects, vec![h.clone()]);
    let stats = store.remove_orphans(&report).await.unwrap();
    assert_eq!(stats.objects_removed, 1);
    assert!(!path.exists());
}

#[tokio::test]
async fn unreadable_registration_is_treated_as_an_orphan_by_file_age() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let r = store.put_bytes(meta(), b"payload").await.unwrap();
    let marker = store
        .root()
        .join("owners")
        .join(r.sha256.shards().0)
        .join(r.sha256.shards().1)
        .join(r.sha256.as_str())
        .join(r.id.to_string());
    std::fs::write(&marker, b"{ truncated").unwrap();
    let report = store
        .find_orphans(&HashSet::new(), now() + ChronoDuration::days(365 * 100))
        .await
        .unwrap();
    assert_eq!(report.artifacts.len(), 1);
    assert_eq!(report.artifacts[0].id, r.id);
    // A live id is never reported, however damaged its registration.
    let live: HashSet<_> = [r.id].into_iter().collect();
    assert!(
        store
            .find_orphans(&live, now() + ChronoDuration::days(365 * 100))
            .await
            .unwrap()
            .is_empty()
    );
}

// ---------------------------------------------------------------- redaction

#[tokio::test]
async fn redaction_policy_scrubs_text_before_it_reaches_the_store() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let redactor = Arc::new(craft_observability::Redactor::new().unwrap());
    assert!(redactor.register_secret("fake-secret-value-123"));
    let text = b"log line token=fake-secret-value-123 end";

    // Disabled: stored verbatim.
    let (raw, changed) = put_with_policy(
        &store,
        &redactor,
        RedactionPolicy::Disabled,
        meta(),
        &mut &text[..],
    )
    .await
    .unwrap();
    assert!(!changed);
    assert_eq!(store.read(&raw, ByteRange::FULL).await.unwrap(), text);

    // TextOnly: scrubbed, and the hash is of the scrubbed bytes.
    let (red, changed) = put_with_policy(
        &store,
        &redactor,
        RedactionPolicy::TextOnly,
        meta(),
        &mut &text[..],
    )
    .await
    .unwrap();
    assert!(changed);
    let stored = store.read(&red, ByteRange::FULL).await.unwrap();
    assert!(
        !String::from_utf8(stored.clone())
            .unwrap()
            .contains("fake-secret-value-123")
    );
    assert_eq!(red.sha256, sha(&stored));
    for p in files(store.root()) {
        let content = std::fs::read(&p).unwrap_or_default();
        if p.starts_with(store.root().join("objects")) && sha(&content) == red.sha256 {
            assert!(!String::from_utf8_lossy(&content).contains("fake-secret-value-123"));
        }
    }

    // Binary content: TextOnly passes it through, RequireText refuses it.
    let bin = PutMeta::new("application/octet-stream", now());
    let (b, changed) = put_with_policy(
        &store,
        &redactor,
        RedactionPolicy::TextOnly,
        bin.clone(),
        &mut &text[..],
    )
    .await
    .unwrap();
    assert!(!changed);
    assert_eq!(store.read(&b, ByteRange::FULL).await.unwrap(), text);
    let err = put_with_policy(
        &store,
        &redactor,
        RedactionPolicy::RequireText,
        bin,
        &mut &text[..],
    )
    .await;
    assert!(matches!(err, Err(ArtifactError::NotText)));
    // Invalid UTF-8 declared as text is refused rather than stored raw.
    let err = put_with_policy(
        &store,
        &redactor,
        RedactionPolicy::TextOnly,
        meta(),
        &mut &[0xffu8, 0xfe][..],
    )
    .await;
    assert!(matches!(err, Err(ArtifactError::NotText)));
}

// --------------------------------------------------------- object-safe use

#[tokio::test]
async fn usable_through_a_trait_object() {
    let dir = TempDir::new().unwrap();
    let store: Arc<dyn ArtifactBackend> = Arc::new(open(&dir).await);
    let r = store.put_bytes(meta(), b"dyn").await.unwrap();
    assert_eq!(store.read(&r, ByteRange::FULL).await.unwrap(), b"dyn");
}
