//! Durable, bounded, paginated per-process output logs.
//!
//! # Layout
//!
//! ```text
//! <log dir>/
//!   <process id>/                          (mode 0700 on Unix)
//!     seg-00000000000000000000.jsonl       (mode 0600 on Unix)
//!     seg-00000000000004194301.jsonl
//! ```
//!
//! Each segment is named after the offset of its first chunk (20 zero-padded
//! digits, so lexical and numeric order agree) and holds one chunk per line:
//!
//! ```text
//! {"o":4194301,"s":"stderr","t":"warning: unused import\n"}
//! ```
//!
//! `o` is the chunk's offset, `s` its stream and `t` its already **redacted**
//! text. Offsets are those of [`LogBuffer`](super::LogBuffer): bytes of stored
//! text over the life of the process, both streams sharing one offset space.
//!
//! # Bound
//!
//! The writer keeps a two-segment ring. Before a line would push the current
//! segment past `max_bytes / 2` it starts a new segment and deletes all but
//! the newest two, so the directory holds at most `max_bytes` of framed lines.
//! The single exception is one line that alone exceeds `max_bytes / 2`: it is
//! still written whole, so the directory never exceeds
//! `max(max_bytes, 2 * largest line)`. The process manager's lines are small
//! in practice: a chunk is at most one pipe read (8 KiB) plus a pending
//! partial line ([`LineAssembler::MAX_PENDING`](super::LineAssembler::MAX_PENDING)),
//! before redaction and JSON escaping. Discarded output is reported by readers
//! as [`LogSlice::missed_bytes`].
//!
//! # Durability
//!
//! Every chunk is written and flushed to the operating system before the next
//! one, so the log survives a daemon crash or restart (it is not `fsync`ed,
//! so a power loss may lose the most recent lines). Readers need only the
//! files: they work for processes the daemon no longer supervises. A torn
//! last line (crash mid-write) or any other unparsable line is skipped.
//!
//! # Retention
//!
//! Directories are never removed by the writer. The daemon removes old ones
//! at startup with [`sweep_logs`], or one at a time with [`remove_log`].
//!
//! # Path safety
//!
//! Paths are built only from a [`ProcessId`]'s `Display` form (a validated
//! `prc_<uuid>`) and from offsets; never from untrusted strings. New segment
//! files are created with `create_new`, so a pre-existing file or symlink at
//! that name is never followed or overwritten.

use std::collections::{HashSet, VecDeque};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use craft_domain::ids::ProcessId;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

use super::log::{LogChunk, LogSlice, SliceCollector};
use crate::executor::StreamKind;

const SEGMENT_PREFIX: &str = "seg-";
const SEGMENT_SUFFIX: &str = ".jsonl";
/// Initial window when looking for the last complete line of a segment.
const TAIL_WINDOW: u64 = 64 * 1024;

/// Result of reading a process's on-disk log.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LogRead {
    /// The requested page, with [`LogBuffer::since`](super::LogBuffer::since)
    /// semantics.
    pub slice: LogSlice,
    /// Offset one past the last stored byte. More output is available when
    /// `slice.next_offset < end_offset`.
    pub end_offset: u64,
}

impl LogRead {
    /// Whether output beyond this page is already stored.
    #[must_use]
    pub fn has_more(&self) -> bool {
        self.slice.next_offset < self.end_offset
    }
}

#[derive(Serialize)]
struct FrameRef<'a> {
    o: u64,
    s: StreamKind,
    t: &'a str,
}

#[derive(Deserialize)]
struct Frame {
    o: u64,
    s: StreamKind,
    t: String,
}

impl From<Frame> for LogChunk {
    fn from(frame: Frame) -> Self {
        Self {
            offset: frame.o,
            stream: frame.s,
            text: frame.t,
        }
    }
}

/// The directory holding `id`'s log under `dir`.
#[must_use]
pub fn process_log_dir(dir: &Path, id: ProcessId) -> PathBuf {
    dir.join(id.to_string())
}

fn segment_name(start: u64) -> String {
    format!("{SEGMENT_PREFIX}{start:020}{SEGMENT_SUFFIX}")
}

fn parse_segment_name(name: &str) -> Option<u64> {
    let digits = name
        .strip_prefix(SEGMENT_PREFIX)?
        .strip_suffix(SEGMENT_SUFFIX)?;
    if digits.len() != 20 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Appends chunks of one process's output to its log directory.
///
/// One writer owns a directory: [`LogFileWriter::open`] refuses a directory
/// that already exists. Chunks must be appended in offset order (the process
/// manager serialises its two output pumps so that they are).
#[derive(Debug)]
pub struct LogFileWriter {
    dir: PathBuf,
    /// A segment is rotated before it would exceed this many bytes.
    segment_limit: u64,
    /// Start offsets of the segments on disk, oldest first.
    segments: VecDeque<u64>,
    /// The segment being appended to and its size.
    current: Option<(tokio::fs::File, u64)>,
    /// End of the last appended chunk.
    end: u64,
}

impl LogFileWriter {
    /// Create `id`'s log directory under `dir` (which must exist) with
    /// mode `0700` on Unix. Output is bounded to about `max_bytes` on disk
    /// (see the module documentation).
    ///
    /// # Errors
    /// `AlreadyExists` if the directory exists, or any I/O error.
    pub async fn open(dir: &Path, id: ProcessId, max_bytes: u64) -> io::Result<Self> {
        let path = process_log_dir(dir, id);
        let mut builder = tokio::fs::DirBuilder::new();
        #[cfg(unix)]
        builder.mode(0o700);
        builder.create(&path).await?;
        Ok(Self {
            dir: path,
            segment_limit: (max_bytes / 2).max(1),
            segments: VecDeque::new(),
            current: None,
            end: 0,
        })
    }

    /// The process's log directory.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Append one chunk and flush it so readers see it. Empty chunks are
    /// ignored.
    ///
    /// # Errors
    /// `InvalidInput` if the chunk starts before the end of the previous one;
    /// any I/O error. After an error the log may be incomplete.
    pub async fn append(&mut self, chunk: &LogChunk) -> io::Result<()> {
        if chunk.offset < self.end {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "log chunk at offset {} precedes the end of the log ({})",
                    chunk.offset, self.end
                ),
            ));
        }
        if chunk.text.is_empty() {
            return Ok(());
        }
        let mut line = serde_json::to_vec(&FrameRef {
            o: chunk.offset,
            s: chunk.stream,
            t: &chunk.text,
        })
        .map_err(io::Error::other)?;
        line.push(b'\n');
        let len = line.len() as u64;

        let rotate = match &self.current {
            None => true,
            Some((_, size)) => *size > 0 && size.saturating_add(len) > self.segment_limit,
        };
        if rotate {
            self.rotate(chunk.offset).await?;
        }
        let Some((file, size)) = self.current.as_mut() else {
            return Err(io::Error::other("log segment missing after rotation"));
        };
        file.write_all(&line).await?;
        // tokio files write in the background; flush so readers see the line.
        file.flush().await?;
        *size += len;
        self.end = chunk.end();
        Ok(())
    }

    /// Start a segment at `start` and delete all but the newest two.
    async fn rotate(&mut self, start: u64) -> io::Result<()> {
        if let Some((mut file, _)) = self.current.take() {
            file.flush().await?;
        }
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let file = options.open(self.dir.join(segment_name(start))).await?;
        self.current = Some((file, 0));
        self.segments.push_back(start);
        while self.segments.len() > 2 {
            let Some(oldest) = self.segments.front().copied() else {
                break;
            };
            match tokio::fs::remove_file(self.dir.join(segment_name(oldest))).await {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            self.segments.pop_front();
        }
        Ok(())
    }
}

/// Segment files of a log directory, sorted by start offset. `None` when the
/// directory does not exist.
fn list_segments(path: &Path) -> io::Result<Option<Vec<(u64, PathBuf)>>> {
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut segments = Vec::new();
    for entry in entries {
        let entry = entry?;
        // `file_type` does not follow symlinks: only regular files count.
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        if let Some(start) = name.to_str().and_then(parse_segment_name) {
            segments.push((start, entry.path()));
        }
    }
    segments.sort_by_key(|(start, _)| *start);
    Ok(Some(segments))
}

/// Open the listed segments; one deleted since the listing (rotated away by
/// a live writer) is skipped. Open files stay readable after deletion.
fn open_segments(listed: Vec<(u64, PathBuf)>) -> io::Result<Vec<(u64, File)>> {
    let mut opened = Vec::with_capacity(listed.len());
    for (start, path) in listed {
        match File::open(&path) {
            Ok(file) => opened.push((start, file)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(opened)
}

fn parse_line(line: &[u8]) -> Option<LogChunk> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    if line.is_empty() {
        return None;
    }
    serde_json::from_slice::<Frame>(line).ok().map(Into::into)
}

/// Offer every valid chunk of `file` (from its current position) to `visit`
/// until it returns `false`. Unparsable lines and chunks overlapping
/// already-visited output are skipped. Returns `false` if `visit` stopped.
fn scan_chunks(
    file: &mut File,
    prev_end: &mut u64,
    visit: &mut impl FnMut(&LogChunk) -> bool,
) -> io::Result<bool> {
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Ok(true);
        }
        let Some(chunk) = parse_line(&line) else {
            continue;
        };
        if chunk.offset < *prev_end {
            continue;
        }
        *prev_end = chunk.end();
        if !visit(&chunk) {
            return Ok(false);
        }
    }
}

/// End offset of the last valid chunk in `file`, reading backwards in
/// growing windows so a large segment is not read whole.
fn last_chunk_end(file: &mut File) -> io::Result<Option<u64>> {
    let len = file.metadata()?.len();
    let mut window = TAIL_WINDOW;
    loop {
        let from = len.saturating_sub(window);
        file.seek(SeekFrom::Start(from))?;
        let mut buf = Vec::new();
        file.take(len - from).read_to_end(&mut buf)?;
        let mut lines: Vec<&[u8]> = buf.split(|b| *b == b'\n').collect();
        if from > 0 && !lines.is_empty() {
            // The first piece may start mid-line.
            lines.remove(0);
        }
        if let Some(end) = lines
            .iter()
            .rev()
            .find_map(|l| parse_line(l).map(|c| c.end()))
        {
            return Ok(Some(end));
        }
        if from == 0 {
            return Ok(None);
        }
        window = window.saturating_mul(4);
    }
}

/// Read `id`'s log under `dir`: chunks at or after `offset`, at most
/// `max_bytes` of text, optionally of one `stream` only. Semantics match
/// [`LogBuffer::since_filtered`](super::LogBuffer::since_filtered); bytes
/// discarded by rotation are reported as `missed_bytes`.
///
/// This is blocking file I/O; call it from `spawn_blocking` in async code.
///
/// # Errors
/// I/O errors other than a missing directory or segment. Unparsable lines are
/// skipped, never reported.
pub fn read_log(
    dir: &Path,
    id: ProcessId,
    offset: u64,
    max_bytes: usize,
    stream: Option<StreamKind>,
) -> io::Result<Option<LogRead>> {
    let Some(listed) = list_segments(&process_log_dir(dir, id))? else {
        return Ok(None);
    };
    let mut segments = open_segments(listed)?;
    let Some(first_retained) = segments.first().map(|(start, _)| *start) else {
        let slice = SliceCollector::new(offset, 0, max_bytes, stream).finish();
        return Ok(Some(LogRead {
            slice,
            end_offset: 0,
        }));
    };
    let start = offset.max(first_retained);
    let mut collector = SliceCollector::new(offset, first_retained, max_bytes, stream);
    let mut prev_end = 0;
    let mut visit = |chunk: &LogChunk| collector.offer(chunk);
    for i in 0..segments.len() {
        // A segment ends where the next one starts: skip it whole when that
        // is at or before the requested position.
        if segments.get(i + 1).is_some_and(|(next, _)| *next <= start) {
            continue;
        }
        let Some((_, file)) = segments.get_mut(i) else {
            break;
        };
        if !scan_chunks(file, &mut prev_end, &mut visit)? {
            break;
        }
    }
    let end_offset = end_of(&mut segments)?.max(prev_end);
    Ok(Some(LogRead {
        slice: collector.finish(),
        end_offset,
    }))
}

/// End of the stored output: the end of the newest segment's last valid
/// chunk, or that segment's start if it holds none.
fn end_of(segments: &mut [(u64, File)]) -> io::Result<u64> {
    let Some((start, file)) = segments.last_mut() else {
        return Ok(0);
    };
    Ok(last_chunk_end(file)?.unwrap_or(*start))
}

/// The last `max_bytes` of `id`'s stored output (like
/// [`LogBuffer::tail`](super::LogBuffer::tail); `missed_bytes` is always 0).
///
/// # Errors
/// As [`read_log`].
pub fn tail_log(dir: &Path, id: ProcessId, max_bytes: usize) -> io::Result<Option<LogRead>> {
    let Some(listed) = list_segments(&process_log_dir(dir, id))? else {
        return Ok(None);
    };
    let end = end_of(&mut open_segments(listed)?)?;
    let from = end.saturating_sub(max_bytes as u64);
    let read = read_log(dir, id, from, max_bytes.max(1), None)?;
    Ok(read.map(|mut read| {
        read.slice.missed_bytes = 0;
        read
    }))
}

/// Delete `id`'s log directory. Returns whether it existed.
///
/// # Errors
/// I/O errors other than the directory being absent.
pub fn remove_log(dir: &Path, id: ProcessId) -> io::Result<bool> {
    match std::fs::remove_dir_all(process_log_dir(dir, id)) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Newest modification time of a log directory and the files directly in it.
fn newest_mtime(path: &Path) -> io::Result<SystemTime> {
    let mut newest = std::fs::symlink_metadata(path)?.modified()?;
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let modified = entry.metadata()?.modified()?;
        newest = newest.max(modified);
    }
    Ok(newest)
}

/// Retention: delete every process log directory under `dir` whose newest
/// modification time is before `older_than` and whose id is not in `keep`
/// (for example the processes still live or recently referenced). Entries
/// that are not process-id directories (other files, symlinks, foreign
/// names) are left alone. Returns how many directories were removed; a
/// missing `dir` removes nothing.
///
/// # Errors
/// I/O errors listing `dir` or removing a directory. Directories that vanish
/// concurrently are ignored.
pub fn sweep_logs(
    dir: &Path,
    older_than: SystemTime,
    keep: &HashSet<ProcessId>,
) -> io::Result<usize> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let mut removed = 0;
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let Some(id) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<ProcessId>().ok())
        else {
            continue;
        };
        if keep.contains(&id) {
            continue;
        }
        let path = process_log_dir(dir, id);
        let newest = match newest_mtime(&path) {
            Ok(newest) => newest,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        if newest >= older_than {
            continue;
        }
        match std::fs::remove_dir_all(&path) {
            Ok(()) => removed += 1,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(removed)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::process::LogBuffer;

    fn chunk(offset: u64, stream: StreamKind, text: &str) -> LogChunk {
        LogChunk {
            offset,
            stream,
            text: text.to_owned(),
        }
    }

    /// Write `parts` through both a writer and a `LogBuffer` (which assigns
    /// the offsets), returning the buffer as the reference.
    async fn write_all(
        dir: &Path,
        id: ProcessId,
        max_bytes: u64,
        parts: &[(StreamKind, &str)],
    ) -> LogBuffer {
        let reference = LogBuffer::new(usize::MAX / 2);
        let mut writer = LogFileWriter::open(dir, id, max_bytes).await.unwrap();
        for (stream, text) in parts {
            let c = reference.push(*stream, (*text).to_owned());
            writer.append(&c).await.unwrap();
        }
        reference
    }

    fn segment_files(dir: &Path, id: ProcessId) -> Vec<(u64, u64)> {
        list_segments(&process_log_dir(dir, id))
            .unwrap()
            .unwrap()
            .into_iter()
            .map(|(start, path)| (start, std::fs::metadata(path).unwrap().len()))
            .collect()
    }

    fn read_all(dir: &Path, id: ProcessId, page: usize, stream: Option<StreamKind>) -> LogSlice {
        let mut offset = 0;
        let mut out = LogSlice::default();
        let mut pages = 0;
        loop {
            let read = read_log(dir, id, offset, page, stream).unwrap().unwrap();
            if offset == 0 {
                out.missed_bytes = read.slice.missed_bytes;
            } else {
                assert_eq!(read.slice.missed_bytes, 0);
            }
            assert!(read.slice.next_offset > offset || !read.has_more());
            out.chunks.extend(read.slice.chunks.iter().cloned());
            let more = read.has_more();
            offset = read.slice.next_offset;
            out.next_offset = offset;
            pages += 1;
            assert!(pages < 100_000, "paging did not terminate");
            if !more {
                return out;
            }
        }
    }

    #[tokio::test]
    async fn round_trip_with_streams_and_offsets() {
        let tmp = tempfile::tempdir().unwrap();
        let id = ProcessId::new();
        let reference = write_all(
            tmp.path(),
            id,
            1 << 20,
            &[
                (StreamKind::Stdout, "out-1\n"),
                (StreamKind::Stderr, "err-1\n"),
                (StreamKind::Stdout, "out-2 \"quoted\" \u{1b}[0m\n"),
            ],
        )
        .await;
        let read = read_log(tmp.path(), id, 0, 1 << 20, None).unwrap().unwrap();
        assert_eq!(read.slice, reference.since(0, 1 << 20));
        assert_eq!(read.end_offset, reference.total_bytes());
        assert!(!read.has_more());
        assert_eq!(read.slice.chunks[1].stream, StreamKind::Stderr);
    }

    #[tokio::test]
    async fn missing_directory_is_none_and_empty_directory_is_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let id = ProcessId::new();
        assert!(read_log(tmp.path(), id, 0, 10, None).unwrap().is_none());
        assert!(tail_log(tmp.path(), id, 10).unwrap().is_none());
        let _writer = LogFileWriter::open(tmp.path(), id, 100).await.unwrap();
        let read = read_log(tmp.path(), id, 5, 10, None).unwrap().unwrap();
        assert!(read.slice.chunks.is_empty());
        assert_eq!(read.slice.next_offset, 5);
        assert_eq!(read.end_offset, 0);
        assert!(!read.has_more());
    }

    #[tokio::test]
    async fn open_refuses_an_existing_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let id = ProcessId::new();
        let _first = LogFileWriter::open(tmp.path(), id, 100).await.unwrap();
        let err = LogFileWriter::open(tmp.path(), id, 100).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let id = ProcessId::new();
        write_all(tmp.path(), id, 100, &[(StreamKind::Stdout, "secret-ish\n")]).await;
        let dir = process_log_dir(tmp.path(), id);
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        let seg = dir.join(segment_name(0));
        let mode = std::fs::metadata(seg).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[tokio::test]
    async fn rotation_keeps_two_segments_within_the_bound_and_reports_missed_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let id = ProcessId::new();
        let max = 1000;
        let lines: Vec<String> = (0..200).map(|i| format!("line {i:04}\n")).collect();
        let reference = LogBuffer::new(usize::MAX / 2);
        let mut writer = LogFileWriter::open(tmp.path(), id, max).await.unwrap();
        for (i, line) in lines.iter().enumerate() {
            let stream = if i % 3 == 0 {
                StreamKind::Stderr
            } else {
                StreamKind::Stdout
            };
            writer
                .append(&reference.push(stream, line.clone()))
                .await
                .unwrap();
            let files = segment_files(tmp.path(), id);
            assert!(files.len() <= 2, "{files:?}");
            let total: u64 = files.iter().map(|(_, len)| len).sum();
            assert!(total <= max, "{total} > {max}");
            assert!(files.iter().all(|(_, len)| *len <= max / 2));
        }
        let files = segment_files(tmp.path(), id);
        assert_eq!(files.len(), 2);
        let first_retained = files[0].0;
        assert!(first_retained > 0);

        let read = read_log(tmp.path(), id, 0, 1 << 20, None).unwrap().unwrap();
        assert_eq!(read.slice.missed_bytes, first_retained);
        assert_eq!(read.slice.chunks[0].offset, first_retained);
        assert_eq!(read.end_offset, reference.total_bytes());
        // Everything retained matches the reference byte for byte.
        let expected = reference.since(first_retained, 1 << 20);
        assert_eq!(read.slice.chunks, expected.chunks);
        assert_eq!(read.slice.next_offset, reference.total_bytes());

        // Reading from inside the retained range misses nothing.
        let read = read_log(tmp.path(), id, first_retained + 3, 10, None)
            .unwrap()
            .unwrap();
        assert_eq!(read.slice.missed_bytes, 0);
        assert_eq!(read.slice.chunks[0].offset, first_retained + 3);
        // Reading from just before it misses exactly the gap.
        let read = read_log(tmp.path(), id, first_retained - 7, 10, None)
            .unwrap()
            .unwrap();
        assert_eq!(read.slice.missed_bytes, 7);
    }

    #[tokio::test]
    async fn a_line_larger_than_the_cap_is_still_written() {
        let tmp = tempfile::tempdir().unwrap();
        let id = ProcessId::new();
        let big = "x".repeat(500);
        let reference = write_all(
            tmp.path(),
            id,
            100,
            &[
                (StreamKind::Stdout, "small\n"),
                (StreamKind::Stdout, &big),
                (StreamKind::Stdout, &big),
                (StreamKind::Stdout, "tail\n"),
            ],
        )
        .await;
        let files = segment_files(tmp.path(), id);
        assert_eq!(files.len(), 2);
        let read = read_log(tmp.path(), id, 0, 1 << 20, None).unwrap().unwrap();
        assert_eq!(read.end_offset, reference.total_bytes());
        assert_eq!(read.slice.text(), format!("{big}tail\n"));
        assert_eq!(read.slice.missed_bytes, 6 + 500);
    }

    #[tokio::test]
    async fn small_pages_reconstruct_the_log_exactly() {
        let tmp = tempfile::tempdir().unwrap();
        let id = ProcessId::new();
        let reference = write_all(
            tmp.path(),
            id,
            1 << 20,
            &[
                (StreamKind::Stdout, "héllo wörld\n"),
                (StreamKind::Stderr, "→ arrows ←\n"),
                (StreamKind::Stdout, "plain ascii line\n"),
                (StreamKind::Stdout, "日本語のテキスト\n"),
                (StreamKind::Stderr, "e\n"),
            ],
        )
        .await;
        let expected = reference.since(0, usize::MAX).text();
        for page in [1, 2, 3, 4, 5, 7, 64] {
            let mut offset = 0;
            let mut text = String::new();
            let mut pages = 0;
            loop {
                let read = read_log(tmp.path(), id, offset, page, None)
                    .unwrap()
                    .unwrap();
                text.push_str(&read.slice.text());
                assert!(read.slice.text().len() <= page);
                // A page smaller than one character stalls exactly like the
                // in-memory buffer; any page of at least 4 bytes progresses.
                if page >= 4 {
                    assert!(read.slice.next_offset > offset);
                }
                let mem = reference.since(offset, page);
                assert_eq!(read.slice, mem, "page {page} at {offset}");
                let stalled = read.slice.next_offset == offset;
                offset = read.slice.next_offset;
                if !read.has_more() || stalled {
                    break;
                }
                pages += 1;
                assert!(pages < 10_000);
            }
            if page >= 4 {
                assert_eq!(text, expected, "page size {page}");
                assert_eq!(offset, reference.total_bytes());
            }
        }
        let all = read_all(tmp.path(), id, 4, None);
        assert_eq!(all.text(), expected);
        assert_eq!(all.missed_bytes, 0);
    }

    #[tokio::test]
    async fn stream_filter_skips_the_other_stream_and_terminates() {
        let tmp = tempfile::tempdir().unwrap();
        let id = ProcessId::new();
        let mut parts = Vec::new();
        for i in 0..50 {
            parts.push((StreamKind::Stdout, if i % 2 == 0 { "o\n" } else { "out\n" }));
        }
        parts.push((StreamKind::Stderr, "only-error\n"));
        for _ in 0..50 {
            parts.push((StreamKind::Stdout, "more\n"));
        }
        let reference = write_all(tmp.path(), id, 1 << 20, &parts).await;
        let stderr = read_all(tmp.path(), id, 3, Some(StreamKind::Stderr));
        assert_eq!(stderr.text(), "only-error\n");
        assert!(stderr.chunks.iter().all(|c| c.stream == StreamKind::Stderr));
        assert_eq!(stderr.next_offset, reference.total_bytes());
        let stdout = read_all(tmp.path(), id, 1000, Some(StreamKind::Stdout));
        assert!(!stdout.text().contains("only-error"));
        assert_eq!(stdout.next_offset, reference.total_bytes());
        // The in-memory buffer filters identically.
        let mem = reference.since_filtered(0, 1 << 20, Some(StreamKind::Stderr));
        let disk = read_log(tmp.path(), id, 0, 1 << 20, Some(StreamKind::Stderr))
            .unwrap()
            .unwrap();
        assert_eq!(disk.slice, mem);
    }

    #[tokio::test]
    async fn offsets_inside_chunks_and_characters() {
        let tmp = tempfile::tempdir().unwrap();
        let id = ProcessId::new();
        // "aé" is 3 bytes: 'a' at 0, 'é' at 1..3. Then "bc" at 3..5.
        let reference = write_all(
            tmp.path(),
            id,
            1 << 20,
            &[(StreamKind::Stdout, "aé"), (StreamKind::Stderr, "bc")],
        )
        .await;
        for offset in 0..=6 {
            let disk = read_log(tmp.path(), id, offset, 100, None)
                .unwrap()
                .unwrap();
            assert_eq!(disk.slice, reference.since(offset, 100), "offset {offset}");
        }
        // Mid-character: rounded up to the next character boundary.
        let disk = read_log(tmp.path(), id, 2, 100, None).unwrap().unwrap();
        assert_eq!(disk.slice.text(), "bc");
        assert_eq!(disk.slice.chunks[0].offset, 3);
        assert_eq!(disk.slice.next_offset, 5);
        // Mid-chunk on a boundary.
        let disk = read_log(tmp.path(), id, 4, 100, None).unwrap().unwrap();
        assert_eq!(disk.slice.text(), "c");
        assert_eq!(disk.slice.chunks[0].offset, 4);
    }

    #[tokio::test]
    async fn torn_and_corrupt_lines_are_skipped() {
        use std::io::Write;
        let tmp = tempfile::tempdir().unwrap();
        let id = ProcessId::new();
        write_all(
            tmp.path(),
            id,
            1 << 20,
            &[(StreamKind::Stdout, "one\n"), (StreamKind::Stdout, "two\n")],
        )
        .await;
        let seg = process_log_dir(tmp.path(), id).join(segment_name(0));
        let mut file = std::fs::OpenOptions::new().append(true).open(&seg).unwrap();
        // A torn final line, as after a crash mid-write.
        file.write_all(br#"{"o":8,"s":"stdout","t":"thr"#).unwrap();
        drop(file);
        let read = read_log(tmp.path(), id, 0, 100, None).unwrap().unwrap();
        assert_eq!(read.slice.text(), "one\ntwo\n");
        assert_eq!(read.end_offset, 8);
        assert!(!read.has_more());
        assert_eq!(
            tail_log(tmp.path(), id, 4).unwrap().unwrap().slice.text(),
            "two\n"
        );

        // Garbage in the middle (including invalid UTF-8) is skipped too.
        let mut file = std::fs::OpenOptions::new().append(true).open(&seg).unwrap();
        file.write_all(b"\n\xff\xfe garbage\n{\"o\":8,\"s\":\"stdout\",\"t\":\"three\\n\"}\n")
            .unwrap();
        drop(file);
        let read = read_log(tmp.path(), id, 0, 100, None).unwrap().unwrap();
        assert_eq!(read.slice.text(), "one\ntwo\nthree\n");
        assert_eq!(read.end_offset, 14);
    }

    #[tokio::test]
    async fn tail_returns_the_last_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let id = ProcessId::new();
        let reference = write_all(
            tmp.path(),
            id,
            1 << 20,
            &[
                (StreamKind::Stdout, "hello "),
                (StreamKind::Stderr, "world"),
            ],
        )
        .await;
        for n in [0, 1, 5, 8, 1000] {
            let disk = tail_log(tmp.path(), id, n).unwrap().unwrap();
            assert_eq!(disk.slice, reference.tail(n), "tail {n}");
            assert_eq!(disk.end_offset, 11);
        }
    }

    #[tokio::test]
    async fn end_offset_uses_a_tail_window_for_large_segments() {
        let tmp = tempfile::tempdir().unwrap();
        let id = ProcessId::new();
        let line = "y".repeat(1000) + "\n";
        // The last line alone is larger than the first tail window.
        let last = "z".repeat(3 * TAIL_WINDOW as usize);
        let mut parts: Vec<(StreamKind, &str)> = (0..200)
            .map(|_| (StreamKind::Stdout, line.as_str()))
            .collect();
        parts.push((StreamKind::Stderr, last.as_str()));
        let reference = write_all(tmp.path(), id, 1 << 30, &parts).await;
        let read = read_log(tmp.path(), id, 0, 10, None).unwrap().unwrap();
        assert_eq!(read.end_offset, reference.total_bytes());
        assert!(read.has_more());
    }

    #[tokio::test]
    async fn out_of_order_appends_are_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let id = ProcessId::new();
        let mut writer = LogFileWriter::open(tmp.path(), id, 100).await.unwrap();
        writer
            .append(&chunk(0, StreamKind::Stdout, "abc"))
            .await
            .unwrap();
        let err = writer
            .append(&chunk(1, StreamKind::Stdout, "x"))
            .await
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[tokio::test]
    async fn remove_and_sweep() {
        let tmp = tempfile::tempdir().unwrap();
        let old_kept = ProcessId::new();
        let old_dropped = ProcessId::new();
        let fresh = ProcessId::new();
        for id in [old_kept, old_dropped, fresh] {
            write_all(tmp.path(), id, 100, &[(StreamKind::Stdout, "x\n")]).await;
        }
        // Not process-id directories: left alone.
        std::fs::create_dir(tmp.path().join("not-a-process")).unwrap();
        std::fs::write(tmp.path().join(ProcessId::new().to_string()), b"file").unwrap();

        let past = SystemTime::now() - Duration::from_secs(3600);
        for id in [old_kept, old_dropped] {
            let dir = process_log_dir(tmp.path(), id);
            for path in [dir.join(segment_name(0)), dir.clone()] {
                File::options()
                    .read(true)
                    .open(&path)
                    .unwrap()
                    .set_modified(past)
                    .unwrap();
            }
        }
        let cutoff = SystemTime::now() - Duration::from_secs(60);
        let keep = HashSet::from([old_kept]);
        assert_eq!(sweep_logs(tmp.path(), cutoff, &keep).unwrap(), 1);
        assert!(!process_log_dir(tmp.path(), old_dropped).exists());
        assert!(process_log_dir(tmp.path(), old_kept).exists());
        assert!(process_log_dir(tmp.path(), fresh).exists());
        assert!(tmp.path().join("not-a-process").exists());
        assert_eq!(sweep_logs(tmp.path(), cutoff, &keep).unwrap(), 0);
        assert_eq!(
            sweep_logs(&tmp.path().join("absent"), cutoff, &keep).unwrap(),
            0
        );

        assert!(remove_log(tmp.path(), fresh).unwrap());
        assert!(!remove_log(tmp.path(), fresh).unwrap());
        assert!(read_log(tmp.path(), fresh, 0, 10, None).unwrap().is_none());
    }
}
