//! Incremental Server-Sent Events parser (WHATWG HTML §9.2).
//!
//! * Lines end with `\n`, `\r\n` or `\r`; a `\r\n` pair split across chunks is
//!   handled.
//! * `data` lines are joined with `\n`; `:` lines are comments; a single leading
//!   space after the colon is stripped; a UTF-8 BOM at the start is ignored.
//! * An event is dispatched by a blank line and only if it has data (events with
//!   only `event:`/`id:` fields and no data are dropped, as the spec requires).
//! * An event still incomplete at end of input is discarded; adapters detect
//!   truncation through the missing terminal event instead.
//! * `[DONE]`-style sentinels are **not** interpreted here; adapters own them.
//! * Parsing is invariant under chunk boundaries: feeding the bytes in any split
//!   yields the same events (property-tested).
//!
//! Memory is bounded: a line or event larger than [`SseParser::with_limit`]'s limit
//! is an error rather than unbounded buffering.

use bytes::Bytes;
use futures::stream::BoxStream;
use futures::{Stream, StreamExt};

use crate::error::TransportError;

/// Default limit on a single line / event (8 MiB).
pub const DEFAULT_MAX_EVENT_BYTES: usize = 8 * 1024 * 1024;

/// One dispatched event.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SseEvent {
    /// The `event:` field, if present.
    pub event: Option<String>,
    /// The joined `data:` lines.
    pub data: String,
    /// The last `id:` field seen on this stream so far.
    pub id: Option<String>,
    /// The `retry:` field in milliseconds, if present on this event.
    pub retry: Option<u64>,
}

/// Parser failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("SSE event exceeded the {limit} byte limit")]
pub struct SseLimitExceeded {
    /// The configured limit.
    pub limit: usize,
}

/// Push-style incremental parser.
#[derive(Debug, Clone)]
pub struct SseParser {
    line: Vec<u8>,
    /// The previous byte was a `\r` that terminated a line.
    after_cr: bool,
    at_start: bool,
    data: String,
    has_data: bool,
    event: Option<String>,
    retry: Option<u64>,
    last_id: Option<String>,
    event_bytes: usize,
    limit: usize,
}

impl Default for SseParser {
    fn default() -> Self {
        Self::new()
    }
}

impl SseParser {
    /// A parser with the default size limit.
    #[must_use]
    pub fn new() -> Self {
        Self::with_limit(DEFAULT_MAX_EVENT_BYTES)
    }

    /// A parser limiting the bytes buffered for one event.
    #[must_use]
    pub fn with_limit(limit: usize) -> Self {
        Self {
            line: Vec::new(),
            after_cr: false,
            at_start: true,
            data: String::new(),
            has_data: false,
            event: None,
            retry: None,
            last_id: None,
            event_bytes: 0,
            limit,
        }
    }

    /// Whether a partial event or line is buffered.
    #[must_use]
    pub fn has_pending(&self) -> bool {
        !self.line.is_empty() || self.has_data || self.event.is_some()
    }

    /// Feeds bytes; returns the events completed by them.
    ///
    /// # Errors
    /// [`SseLimitExceeded`] when buffered data exceeds the limit.
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<SseEvent>, SseLimitExceeded> {
        let mut out = Vec::new();
        for &b in chunk {
            if self.after_cr {
                self.after_cr = false;
                if b == b'\n' {
                    continue; // second half of CRLF
                }
            }
            match b {
                b'\r' => {
                    self.after_cr = true;
                    self.end_line(&mut out);
                }
                b'\n' => self.end_line(&mut out),
                _ => {
                    self.line.push(b);
                    self.event_bytes += 1;
                    if self.event_bytes > self.limit {
                        return Err(SseLimitExceeded { limit: self.limit });
                    }
                }
            }
        }
        Ok(out)
    }

    /// Signals end of input and discards any incomplete event.
    pub fn finish(&mut self) {
        *self = Self {
            last_id: self.last_id.take(),
            limit: self.limit,
            ..Self::with_limit(self.limit)
        };
    }

    fn end_line(&mut self, out: &mut Vec<SseEvent>) {
        let raw = std::mem::take(&mut self.line);
        let mut line = String::from_utf8_lossy(&raw).into_owned();
        if self.at_start {
            self.at_start = false;
            if let Some(rest) = line.strip_prefix('\u{feff}') {
                line = rest.to_owned();
            }
        }
        if line.is_empty() {
            self.dispatch(out);
            return;
        }
        if line.starts_with(':') {
            return;
        }
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line.as_str(), ""),
        };
        match field {
            "data" => {
                if self.has_data {
                    self.data.push('\n');
                }
                self.data.push_str(value);
                self.has_data = true;
            }
            "event" => self.event = Some(value.to_owned()),
            // An id containing NUL is ignored (it falls through to `_`).
            "id" if !value.contains('\0') => self.last_id = Some(value.to_owned()),
            "retry" if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => {
                self.retry = value.parse().ok();
            }
            _ => {}
        }
    }

    fn dispatch(&mut self, out: &mut Vec<SseEvent>) {
        self.event_bytes = 0;
        let event = self.event.take();
        let retry = self.retry.take();
        if !self.has_data {
            return;
        }
        self.has_data = false;
        out.push(SseEvent {
            event: event.filter(|e| !e.is_empty()),
            data: std::mem::take(&mut self.data),
            id: self.last_id.clone(),
            retry,
        });
    }
}

/// Adapts a byte stream into a stream of events.
///
/// Ends after the body ends (discarding an incomplete trailing event). Transport
/// errors and limit violations are yielded and terminate the stream.
pub fn sse_events<S>(body: S) -> BoxStream<'static, Result<SseEvent, TransportError>>
where
    S: Stream<Item = Result<Bytes, TransportError>> + Send + Unpin + 'static,
{
    sse_events_with_limit(body, DEFAULT_MAX_EVENT_BYTES)
}

/// Like [`sse_events`] with an explicit per-event size limit.
pub fn sse_events_with_limit<S>(
    mut body: S,
    limit: usize,
) -> BoxStream<'static, Result<SseEvent, TransportError>>
where
    S: Stream<Item = Result<Bytes, TransportError>> + Send + Unpin + 'static,
{
    Box::pin(async_stream::stream! {
        let mut parser = SseParser::with_limit(limit);
        while let Some(chunk) = body.next().await {
            match chunk {
                Ok(bytes) => match parser.push(&bytes) {
                    Ok(events) => {
                        for ev in events {
                            yield Ok(ev);
                        }
                    }
                    Err(e) => {
                        yield Err(TransportError::BodyTooLarge { limit: e.limit });
                        return;
                    }
                },
                Err(e) => {
                    yield Err(e);
                    return;
                }
            }
        }
        parser.finish();
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn parse_all(input: &[u8]) -> Vec<SseEvent> {
        let mut p = SseParser::new();
        p.push(input).unwrap()
    }

    fn parse_split(input: &[u8], cuts: &[usize]) -> Vec<SseEvent> {
        let mut p = SseParser::new();
        let mut out = Vec::new();
        let mut prev = 0;
        let mut points: Vec<usize> = cuts.iter().map(|c| c % (input.len() + 1)).collect();
        points.sort_unstable();
        for c in points {
            out.extend(p.push(&input[prev..c]).unwrap());
            prev = c;
        }
        out.extend(p.push(&input[prev..]).unwrap());
        out
    }

    #[test]
    fn basic_event() {
        let evs = parse_all(b"event: ping\ndata: hello\n\n");
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].event.as_deref(), Some("ping"));
        assert_eq!(evs[0].data, "hello");
    }

    #[test]
    fn multiline_data_joined() {
        let evs = parse_all(b"data: a\ndata: b\ndata:\ndata: c\n\n");
        assert_eq!(evs[0].data, "a\nb\n\nc");
    }

    #[test]
    fn comments_and_unknown_fields_ignored() {
        let evs = parse_all(b": keepalive\nfoo: bar\ndata: x\n\n");
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].data, "x");
    }

    #[test]
    fn all_line_endings() {
        for sep in ["\n", "\r\n", "\r"] {
            let input = format!("data: one{sep}{sep}data: two{sep}{sep}");
            let evs = parse_all(input.as_bytes());
            assert_eq!(evs.len(), 2, "sep {sep:?}");
            assert_eq!(evs[1].data, "two");
        }
    }

    #[test]
    fn crlf_split_across_chunks_is_one_terminator() {
        let mut p = SseParser::new();
        let mut evs = p.push(b"data: a\r").unwrap();
        evs.extend(p.push(b"\n\r\n").unwrap());
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].data, "a");
    }

    #[test]
    fn only_one_leading_space_stripped() {
        assert_eq!(parse_all(b"data:  x\n\n")[0].data, " x");
        assert_eq!(parse_all(b"data:x\n\n")[0].data, "x");
    }

    #[test]
    fn field_without_colon_has_empty_value() {
        let evs = parse_all(b"data\n\n");
        assert_eq!(evs[0].data, "");
    }

    #[test]
    fn event_without_data_not_dispatched_and_type_resets() {
        let evs = parse_all(b"event: a\n\ndata: x\n\n");
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].event, None);
    }

    #[test]
    fn bom_stripped_once() {
        let evs = parse_all("\u{feff}data: x\n\n".as_bytes());
        assert_eq!(evs[0].data, "x");
    }

    #[test]
    fn id_persists_and_retry_parsed() {
        let evs = parse_all(b"id: 7\nretry: 1500\ndata: a\n\ndata: b\n\n");
        assert_eq!(evs[0].id.as_deref(), Some("7"));
        assert_eq!(evs[0].retry, Some(1500));
        assert_eq!(evs[1].id.as_deref(), Some("7"));
        assert_eq!(evs[1].retry, None);
    }

    #[test]
    fn done_sentinel_is_plain_data() {
        assert_eq!(parse_all(b"data: [DONE]\n\n")[0].data, "[DONE]");
    }

    #[test]
    fn incomplete_event_is_discarded_at_finish() {
        let mut p = SseParser::new();
        assert!(p.push(b"data: partial").unwrap().is_empty());
        assert!(p.has_pending());
        p.finish();
        assert!(!p.has_pending());
    }

    #[test]
    fn multibyte_utf8_split_inside_character() {
        let input = "data: héllo\n\n".as_bytes();
        let mut p = SseParser::new();
        let mut evs = p.push(&input[..8]).unwrap();
        evs.extend(p.push(&input[8..]).unwrap());
        assert_eq!(evs[0].data, "héllo");
    }

    #[test]
    fn limit_enforced() {
        let mut p = SseParser::with_limit(8);
        assert!(p.push(b"data: 0123456789").is_err());
    }

    #[tokio::test]
    async fn stream_adapter() {
        let chunks: Vec<Result<Bytes, TransportError>> = vec![
            Ok(Bytes::from_static(b"data: a\n")),
            Ok(Bytes::from_static(b"\ndata: b\n\ndata: tail")),
        ];
        let evs: Vec<_> = sse_events(futures::stream::iter(chunks)).collect().await;
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[1].as_ref().unwrap().data, "b");
    }

    #[tokio::test]
    async fn stream_adapter_propagates_errors() {
        let chunks: Vec<Result<Bytes, TransportError>> = vec![
            Ok(Bytes::from_static(b"data: a\n\n")),
            Err(TransportError::Io("reset".into())),
        ];
        let evs: Vec<_> = sse_events(futures::stream::iter(chunks)).collect().await;
        assert!(evs[0].is_ok());
        assert!(evs[1].is_err());
    }

    fn arb_stream() -> impl Strategy<Value = Vec<u8>> {
        let line = prop_oneof![
            "[a-z]{0,6}".prop_map(|s| format!("data: {s}")),
            "[a-z]{0,6}".prop_map(|s| format!("data:{s}")),
            "[a-z]{1,6}".prop_map(|s| format!("event: {s}")),
            "[0-9]{1,3}".prop_map(|s| format!("id: {s}")),
            "[0-9]{1,4}".prop_map(|s| format!("retry: {s}")),
            "[a-z ]{0,6}".prop_map(|s| format!(": {s}")),
            Just(String::new()),
            Just("data".to_owned()),
            "é[a-z]{0,3}".prop_map(|s| format!("data: {s}")),
        ];
        let sep = prop_oneof![Just("\n"), Just("\r\n"), Just("\r")];
        prop::collection::vec((line, sep), 0..30).prop_map(|v| {
            let mut s = String::new();
            for (l, sep) in v {
                s.push_str(&l);
                s.push_str(sep);
            }
            s.into_bytes()
        })
    }

    proptest! {
        #[test]
        fn chunk_split_invariance(
            input in arb_stream(),
            cuts in prop::collection::vec(0usize..400, 0..8),
        ) {
            prop_assert_eq!(parse_all(&input), parse_split(&input, &cuts));
        }

        #[test]
        fn byte_at_a_time_matches_whole(input in arb_stream()) {
            let cuts: Vec<usize> = (0..=input.len()).collect();
            prop_assert_eq!(parse_all(&input), parse_split(&input, &cuts));
        }

        #[test]
        fn never_panics_on_arbitrary_bytes(input in prop::collection::vec(any::<u8>(), 0..200)) {
            let mut p = SseParser::new();
            let _ = p.push(&input);
            p.finish();
        }
    }
}
