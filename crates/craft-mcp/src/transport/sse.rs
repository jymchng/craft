//! A small, bounded Server-Sent Events parser (the subset MCP uses).
//!
//! Implements the WHATWG event-stream interpretation for `data`, `id`,
//! `retry` and `event` fields and comments, with lines ended by `\n` or
//! `\r\n`. Memory is bounded: a pending line plus the data of the event being
//! assembled may not exceed `max_event_bytes`.

/// One dispatched event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SseEvent {
    /// `event:` field (`None` means the default `message`).
    pub event: Option<String>,
    /// Concatenated `data:` lines.
    pub data: String,
}

/// The stream broke the size bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SseTooLarge;

#[derive(Debug)]
pub(crate) struct SseParser {
    pending: Vec<u8>,
    data: String,
    has_data: bool,
    event: Option<String>,
    last_event_id: Option<String>,
    retry_ms: Option<u64>,
    max: usize,
}

impl SseParser {
    pub(crate) fn new(max_event_bytes: usize) -> Self {
        Self {
            pending: Vec::new(),
            data: String::new(),
            has_data: false,
            event: None,
            last_event_id: None,
            retry_ms: None,
            max: max_event_bytes,
        }
    }

    /// The last `id:` seen (the `Last-Event-ID` to resume with).
    pub(crate) fn last_event_id(&self) -> Option<&str> {
        self.last_event_id.as_deref()
    }

    /// The last `retry:` seen, in milliseconds.
    pub(crate) fn retry_ms(&self) -> Option<u64> {
        self.retry_ms
    }

    /// Feed bytes; returns the events completed by them.
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Result<Vec<SseEvent>, SseTooLarge> {
        let mut out = Vec::new();
        let mut rest = chunk;
        while let Some(pos) = rest.iter().position(|&b| b == b'\n') {
            let (head, tail) = rest.split_at(pos);
            rest = &tail[1..];
            if self.pending.len() + head.len() + self.data.len() > self.max {
                return Err(SseTooLarge);
            }
            self.pending.extend_from_slice(head);
            let mut line = std::mem::take(&mut self.pending);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if let Some(event) = self.line(&line) {
                out.push(event);
            }
        }
        if self.pending.len() + rest.len() + self.data.len() > self.max {
            return Err(SseTooLarge);
        }
        self.pending.extend_from_slice(rest);
        Ok(out)
    }

    fn line(&mut self, line: &[u8]) -> Option<SseEvent> {
        if line.is_empty() {
            return self.dispatch();
        }
        if line.first() == Some(&b':') {
            return None;
        }
        let text = String::from_utf8_lossy(line);
        let (field, value) = match text.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (text.as_ref(), ""),
        };
        match field {
            "data" => {
                if self.has_data {
                    self.data.push('\n');
                }
                self.data.push_str(value);
                self.has_data = true;
            }
            "id" if !value.contains('\0') => {
                self.last_event_id = Some(value.chars().take(256).collect());
            }
            "retry" => {
                if let Ok(ms) = value.parse::<u64>() {
                    self.retry_ms = Some(ms);
                }
            }
            "event" => self.event = Some(value.chars().take(64).collect()),
            _ => {}
        }
        None
    }

    fn dispatch(&mut self) -> Option<SseEvent> {
        let event = self.event.take();
        if !self.has_data {
            return None;
        }
        self.has_data = false;
        // WHATWG: an event with an empty data buffer is not dispatched (MCP
        // servers send such "priming" events carrying only an id).
        if self.data.is_empty() {
            return None;
        }
        Some(SseEvent {
            event,
            data: std::mem::take(&mut self.data),
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn parses_events_across_chunks() {
        let mut p = SseParser::new(1024);
        assert!(p.push(b"id: 1\ndata: {\"a\"").unwrap().is_empty());
        let ev = p
            .push(b":1}\r\n\r\n: comment\nretry: 250\nid: 2\ndata\n\n")
            .unwrap();
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].data, "{\"a\":1}");
        assert_eq!(p.last_event_id(), Some("2"));
        assert_eq!(p.retry_ms(), Some(250));
        // A priming event (id, empty data) and multi-line data.
        let ev = p.push(b"event: other\ndata: x\ndata: y\n\n").unwrap();
        assert_eq!(ev[0].event.as_deref(), Some("other"));
        assert_eq!(ev[0].data, "x\ny");
        // An id-only block dispatches nothing.
        assert!(p.push(b"id: 3\n\n").unwrap().is_empty());
        assert_eq!(p.last_event_id(), Some("3"));
    }

    #[test]
    fn bounded() {
        let mut p = SseParser::new(16);
        assert!(p.push(&[b'x'; 32]).is_err());
        let mut p = SseParser::new(16);
        assert!(p.push(b"data: 0123456789\ndata: 0123456789\n").is_err());
    }
}
