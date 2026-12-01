//! Sanitisation: what a cassette is allowed to contain.
//!
//! Two passes protect a cassette, in this order:
//!
//! 1. **Structural** (at capture time, before anything is stored):
//!    * request headers: the value of every credential-bearing header
//!      (`authorization`, `proxy-authorization`, `x-api-key`, `api-key`, `cookie`,
//!      `set-cookie`, any name containing `key`, `token` or `secret`) is replaced by
//!      `[REDACTED]`; the name is kept so replay can assert that the adapter sent it;
//!    * response headers: an allow-list ([`RESPONSE_HEADER_ALLOW_LIST`]); request-id
//!      style headers ([`REQUEST_ID_HEADERS`]) keep their name and get a stable
//!      placeholder value; everything else is dropped and only its *name* is noted;
//!    * the URL: the host is never stored; sensitive query values are `[REDACTED]`.
//! 2. **Content** ([`redact`]): every remaining string (header values, JSON bodies,
//!    text and streamed bodies) goes through a [`Redactor`] (literal secrets registered
//!    on it, plus the built-in secret formats). A streamed body is scanned as a whole,
//!    so a secret split across chunk boundaries is still found; if anything was
//!    replaced the body is stored as one chunk (boundaries of a redacted body are not
//!    meaningful).
//! 3. **Opaque tokens** (also [`redact`]): any run of 64 or more token characters
//!    (reasoning signatures, encrypted payloads) is replaced by `opaque_<digest>`
//!    ([`scrub_opaque`]). The digest is deterministic, so a token that round-trips in
//!    a later request still lines up; chunk boundaries are kept.
//!
//! [`truncate_error_messages`] is an optional fourth step for endpoints whose error
//! messages are over-long. [`leaks`] is the check tests run over committed cassettes.

use std::collections::BTreeMap;

use craft_observability::{REDACTED, Redactor};
use craft_provider::Headers;
use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;

use super::cassette::{Cassette, Chunk, RecordedBody, RecordedRequestBody, RecordedResponse};
use crate::common::is_sensitive_name;

/// Response headers kept verbatim.
pub const RESPONSE_HEADER_ALLOW_LIST: [&str; 4] = [
    "content-type",
    "retry-after",
    "retry-after-ms",
    "cache-control",
];

/// Response headers that carry a per-request id: kept, with a placeholder value.
pub const REQUEST_ID_HEADERS: [&str; 4] =
    ["request-id", "x-request-id", "x-amzn-requestid", "cf-ray"];

/// The placeholder that replaces the request id of exchange `index`.
#[must_use]
pub fn request_id_placeholder(index: usize) -> String {
    format!("req_recorded_{index:04}")
}

fn join(map: &mut BTreeMap<String, String>, name: &str, value: &str) {
    map.entry(name.to_owned())
        .and_modify(|v| {
            v.push_str(", ");
            v.push_str(value);
        })
        .or_insert_with(|| value.to_owned());
}

/// Request headers as stored: lower-case names, credential values redacted, repeated
/// names joined with `, `.
#[must_use]
pub fn request_headers(headers: &Headers) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (name, value) in headers.iter() {
        let name = name.to_ascii_lowercase();
        if is_sensitive_name(&name) {
            out.insert(name, REDACTED.to_owned());
        } else {
            join(&mut out, &name, value);
        }
    }
    out
}

/// Response headers as stored, plus the sorted names of the headers that were dropped.
#[must_use]
pub fn response_headers(
    headers: &Headers,
    exchange_index: usize,
) -> (BTreeMap<String, String>, Vec<String>) {
    let mut kept = BTreeMap::new();
    let mut dropped = Vec::new();
    for (name, value) in headers.iter() {
        let name = name.to_ascii_lowercase();
        if REQUEST_ID_HEADERS.contains(&name.as_str()) {
            kept.insert(name, request_id_placeholder(exchange_index));
        } else if RESPONSE_HEADER_ALLOW_LIST.contains(&name.as_str()) && !is_sensitive_name(&name) {
            join(&mut kept, &name, value);
        } else if !dropped.contains(&name) {
            dropped.push(name);
        }
    }
    dropped.sort();
    (kept, dropped)
}

/// The URL's query pairs with sensitive values redacted.
#[must_use]
pub fn query(url: &Url) -> Vec<(String, String)> {
    url.query_pairs()
        .map(|(k, v)| {
            let v = if is_sensitive_name(&k) {
                REDACTED.to_owned()
            } else {
                v.into_owned()
            };
            (k.into_owned(), v)
        })
        .collect()
}

/// Shortest run of token characters treated as an opaque token.
pub const OPAQUE_MIN_LEN: usize = 64;

fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+' | b'/' | b'=' | b':' | b'.')
}

/// Byte spans of the opaque tokens in `text`: maximal runs of at least
/// [`OPAQUE_MIN_LEN`] characters from `[A-Za-z0-9_+/=:.-]`.
fn opaque_spans(text: &[u8]) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = None;
    for (i, b) in text.iter().enumerate() {
        match (is_token_byte(*b), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                if i - s >= OPAQUE_MIN_LEN {
                    spans.push((s, i));
                }
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start
        && text.len() - s >= OPAQUE_MIN_LEN
    {
        spans.push((s, text.len()));
    }
    spans
}

/// The placeholder of an opaque token: `opaque_` plus the first 16 hex digits of its
/// SHA-256. The same token always maps to the same placeholder, so a value that
/// round-trips (a thinking signature sent back in the next request) still lines up
/// after scrubbing, in the cassette and in the golden alike.
#[must_use]
pub fn opaque_placeholder(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    let mut out = String::from("opaque_");
    for b in digest.iter().take(8) {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Replaces every opaque token in `text`, returning the new text and the number of
/// tokens replaced; `None` when there is none.
///
/// Models and proxies emit long opaque strings (reasoning signatures, encrypted
/// payloads). They are not credentials the redactor knows, but they are secret-shaped,
/// tied to an upstream account and useless to a reader, so cassettes never keep them.
#[must_use]
pub fn scrub_opaque(text: &str) -> Option<(String, u32)> {
    let spans = opaque_spans(text.as_bytes());
    if spans.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (s, e) in &spans {
        out.push_str(&text[at..*s]);
        out.push_str(&opaque_placeholder(&text[*s..*e]));
        at = *e;
    }
    out.push_str(&text[at..]);
    Some((out, u32::try_from(spans.len()).unwrap_or(u32::MAX)))
}

/// [`scrub_opaque`] over every string of a JSON document. Returns the tokens replaced.
pub fn scrub_opaque_json(value: &mut Value) -> u32 {
    match value {
        Value::String(s) => scrub_string(s),
        Value::Array(items) => items.iter_mut().map(scrub_opaque_json).sum(),
        Value::Object(map) => map.values_mut().map(scrub_opaque_json).sum(),
        _ => 0,
    }
}

fn scrub_string(s: &mut String) -> u32 {
    match scrub_opaque(s) {
        Some((clean, n)) => {
            *s = clean;
            n
        }
        None => 0,
    }
}

/// Where offset `b` of the original body lands in the scrubbed body: unchanged text
/// shifts by the size difference of the tokens before it, an offset inside a token
/// moves to the end of that token's placeholder.
fn moved_offset(b: usize, spans: &[(usize, usize)], placeholder_len: usize) -> usize {
    let mut shift_out = 0; // scrubbed bytes produced by the tokens before `b`
    let mut shift_in = 0; // original bytes consumed by the tokens before `b`
    for (s, e) in spans {
        if b <= *s {
            break;
        }
        shift_out += placeholder_len;
        if b < *e {
            // Inside this token.
            return s - shift_in + shift_out;
        }
        shift_in += e - s;
    }
    b - shift_in + shift_out
}

/// [`scrub_opaque`] over a chunked body, keeping the chunk boundaries (see
/// [`moved_offset`]). A chunk that ends up empty gives its delay to the next one.
fn scrub_opaque_chunks(chunks: &mut Vec<Chunk>) -> u32 {
    let Ok(bytes) = body_bytes(chunks) else {
        return 0;
    };
    let spans = opaque_spans(&bytes);
    if spans.is_empty() {
        return 0;
    }
    let placeholder_len = opaque_placeholder("").len();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    for (s, e) in &spans {
        out.extend_from_slice(&bytes[at..*s]);
        // Token bytes are ASCII by construction.
        let token = String::from_utf8_lossy(&bytes[*s..*e]);
        out.extend_from_slice(opaque_placeholder(&token).as_bytes());
        at = *e;
    }
    out.extend_from_slice(&bytes[at..]);

    let mut rebuilt = Vec::with_capacity(chunks.len());
    let mut original_end = 0;
    let mut from = 0;
    let mut carried_delay = 0;
    for chunk in chunks.iter() {
        original_end += chunk.bytes().map(|b| b.len()).unwrap_or(0);
        let to = moved_offset(original_end, &spans, placeholder_len).min(out.len());
        let delay = carried_delay + chunk.delay_ms;
        if to > from {
            rebuilt.push(Chunk::from_bytes(&out[from..to], delay));
            carried_delay = 0;
            from = to;
        } else {
            carried_delay = delay;
        }
    }
    *chunks = rebuilt;
    u32::try_from(spans.len()).unwrap_or(u32::MAX)
}

/// The redacted form of `text`, or `None` when redaction changes nothing.
///
/// Compared by content: the redactor may hand back an owned copy of an unchanged
/// string, so the `Cow` variant says nothing.
fn redacted_text(redactor: &Redactor, text: &str) -> Option<String> {
    let clean = redactor.redact_str(text);
    (clean != text).then(|| clean.into_owned())
}

fn redact_string(redactor: &Redactor, s: &mut String) -> u32 {
    match redacted_text(redactor, s) {
        Some(clean) => {
            *s = clean;
            1
        }
        None => 0,
    }
}

fn redact_json(redactor: &Redactor, value: &mut Value) -> u32 {
    let before = value.clone();
    redactor.redact_value_in_place(value);
    u32::from(before != *value)
}

/// Runs the content pass over `cassette`: the opaque token scrub, then the secret
/// [`Redactor`]. Returns how many fields or tokens changed (zero for a clean
/// recording) and adds the counts to each exchange's
/// [`ExchangeMeta`](super::cassette::ExchangeMeta).
///
/// The pass is idempotent: running it again changes nothing.
pub fn redact(cassette: &mut Cassette, redactor: &Redactor) -> usize {
    let mut total = redact_string(redactor, &mut cassette.meta.notes) as usize;
    for ex in &mut cassette.exchanges {
        let mut redacted = 0;
        let mut scrubbed = 0;
        for v in ex.request.headers.values_mut() {
            scrubbed += scrub_string(v);
            redacted += redact_string(redactor, v);
        }
        for (_, v) in &mut ex.request.query {
            scrubbed += scrub_string(v);
            redacted += redact_string(redactor, v);
        }
        match &mut ex.request.body {
            RecordedRequestBody::Json { json } => {
                scrubbed += scrub_opaque_json(json);
                redacted += redact_json(redactor, json);
            }
            RecordedRequestBody::Text { text } => {
                scrubbed += scrub_string(text);
                redacted += redact_string(redactor, text);
            }
            RecordedRequestBody::Empty | RecordedRequestBody::Base64 { .. } => {}
        }
        if let RecordedResponse::Http { headers, body, .. } = &mut ex.response {
            for v in headers.values_mut() {
                redacted += redact_string(redactor, v);
            }
            match body {
                RecordedBody::Empty => {}
                RecordedBody::Json { json } => {
                    scrubbed += scrub_opaque_json(json);
                    redacted += redact_json(redactor, json);
                }
                RecordedBody::Text { text } => {
                    scrubbed += scrub_string(text);
                    redacted += redact_string(redactor, text);
                }
                RecordedBody::Chunks { chunks, .. } => {
                    // Opaque tokens first: that scrub keeps chunk boundaries, and what
                    // it removes can no longer trip a redaction rule.
                    scrubbed += scrub_opaque_chunks(chunks);
                    // Then scan the body as a whole: a secret may straddle a boundary.
                    if let Ok(bytes) = body_bytes(chunks)
                        && let Ok(text) = std::str::from_utf8(&bytes)
                        && let Some(clean) = redacted_text(redactor, text)
                    {
                        let delay_ms = chunks.iter().map(|c| c.delay_ms).sum();
                        *chunks = vec![Chunk::from_bytes(clean.as_bytes(), delay_ms)];
                        redacted += 1;
                    }
                }
            }
        }
        ex.meta.redacted_fields += redacted;
        ex.meta.opaque_tokens_scrubbed += scrubbed;
        total += (redacted + scrubbed) as usize;
    }
    total
}

fn body_bytes(chunks: &[Chunk]) -> Result<Vec<u8>, super::cassette::CassetteError> {
    let mut out = Vec::new();
    for c in chunks {
        out.extend_from_slice(&c.bytes()?);
    }
    Ok(out)
}

/// Cuts provider error messages longer than `max_chars` in JSON error bodies (status
/// 400 and above, `error.message`). Returns how many were cut.
///
/// An error message is free text, not protocol structure, and an endpoint may put
/// anything into it (a local proxy lists every model it fronts when asked for an
/// unknown one). The cut keeps the JSON shape and appends a marker naming the number
/// of characters removed; the exchange is flagged `error_message_truncated`.
pub fn truncate_error_messages(cassette: &mut Cassette, max_chars: usize) -> usize {
    let mut cut = 0;
    for ex in &mut cassette.exchanges {
        let RecordedResponse::Http {
            status,
            body: RecordedBody::Json { json },
            ..
        } = &mut ex.response
        else {
            continue;
        };
        if *status < 400 {
            continue;
        }
        let Some(Value::String(message)) = json.pointer_mut("/error/message") else {
            continue;
        };
        let total = message.chars().count();
        if total <= max_chars {
            continue;
        }
        let kept: String = message.chars().take(max_chars).collect();
        *message = format!(
            "{kept} [truncated by recorder: {} characters removed]",
            total - max_chars
        );
        ex.meta.error_message_truncated = true;
        cut += 1;
    }
    cut
}

/// Checks a cassette for content that must never be committed. Returns one line per
/// finding, naming the location and the rule, **never the offending text**.
///
/// * a credential header whose value is not `[REDACTED]`;
/// * any of `forbidden` (literal secrets such as the API key used for the recording)
///   appearing anywhere in the serialised cassette;
/// * anything the built-in secret formats of `redactor` would still replace.
#[must_use]
pub fn leaks(cassette: &Cassette, redactor: &Redactor, forbidden: &[&str]) -> Vec<String> {
    let mut findings = Vec::new();
    for (i, ex) in cassette.exchanges.iter().enumerate() {
        for (name, value) in &ex.request.headers {
            if is_sensitive_name(name) && value != REDACTED {
                findings.push(format!(
                    "exchange {i}: request header `{name}` is not redacted"
                ));
            }
        }
        if let RecordedResponse::Http { headers, .. } = &ex.response {
            for name in headers.keys() {
                let allowed = RESPONSE_HEADER_ALLOW_LIST.contains(&name.as_str())
                    || REQUEST_ID_HEADERS.contains(&name.as_str());
                if !allowed {
                    findings.push(format!(
                        "exchange {i}: response header `{name}` is not on the allow-list"
                    ));
                }
            }
        }
    }
    match cassette.to_json() {
        Ok(text) => {
            for (n, secret) in forbidden.iter().enumerate() {
                if !secret.is_empty() && text.contains(secret) {
                    findings.push(format!("forbidden literal #{n} appears in the cassette"));
                }
            }
        }
        Err(e) => findings.push(format!("cassette does not serialise: {e}")),
    }
    let mut copy = cassette.clone();
    let would_change = redact(&mut copy, redactor);
    if would_change > 0 {
        findings.push(format!(
            "{would_change} field(s) still contain secret-shaped content (redaction is not a fixpoint)"
        ));
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recording::cassette::{
        CassetteMeta, Exchange, ExchangeMeta, RecordedHttpRequest, StreamEnd,
    };
    use serde_json::json;

    const DUMMY: &str = "dummy-api-key-for-tests";

    #[test]
    fn request_headers_keep_names_and_drop_credentials() {
        let mut h = Headers::new();
        h.insert("X-Api-Key", DUMMY);
        h.insert("Authorization", format!("Bearer {DUMMY}"));
        h.insert("Cookie", "session=abc");
        h.insert("x-custom-token", "t");
        h.insert("anthropic-version", "2023-06-01");
        h.insert("accept", "application/json");
        let out = request_headers(&h);
        for name in ["x-api-key", "authorization", "cookie", "x-custom-token"] {
            assert_eq!(out[name], REDACTED, "{name}");
        }
        assert_eq!(out["anthropic-version"], "2023-06-01");
        assert_eq!(out["accept"], "application/json");
        assert!(!format!("{out:?}").contains(DUMMY));
    }

    #[test]
    fn response_headers_use_an_allow_list_and_stable_ids() {
        let mut h = Headers::new();
        h.insert("Content-Type", "text/event-stream");
        h.insert("Request-Id", "2f6073f2-d456-4d85-a9cb-d53901b21869");
        h.insert("Retry-After", "3");
        h.insert("Date", "Tue, 01 Dec 2026 12:37:01 GMT");
        h.insert("Set-Cookie", "session=abc");
        h.insert("Transfer-Encoding", "chunked");
        let (kept, dropped) = response_headers(&h, 7);
        assert_eq!(kept["content-type"], "text/event-stream");
        assert_eq!(kept["request-id"], "req_recorded_0007");
        assert_eq!(kept["retry-after"], "3");
        assert_eq!(kept.len(), 3);
        assert_eq!(dropped, ["date", "set-cookie", "transfer-encoding"]);
    }

    #[test]
    fn query_values_of_sensitive_names_are_redacted() {
        let url = Url::parse("http://h.test/v1/models?limit=10&api_key=abc").unwrap();
        assert_eq!(
            query(&url),
            vec![
                ("limit".to_owned(), "10".to_owned()),
                ("api_key".to_owned(), REDACTED.to_owned())
            ]
        );
    }

    fn cassette_with(body: RecordedBody, request: serde_json::Value) -> Cassette {
        let mut c = Cassette::new(CassetteMeta::synthetic("s", "anthropic", "m"));
        c.exchanges.push(Exchange {
            request: RecordedHttpRequest {
                method: "POST".into(),
                path: "/v1/messages".into(),
                query: vec![],
                headers: BTreeMap::from([("x-api-key".to_owned(), REDACTED.to_owned())]),
                body: RecordedRequestBody::Json { json: request },
            },
            response: RecordedResponse::Http {
                status: 200,
                headers: BTreeMap::from([(
                    "content-type".to_owned(),
                    "text/event-stream".to_owned(),
                )]),
                body,
            },
            meta: ExchangeMeta::default(),
        });
        c
    }

    /// A realistic Anthropic payload has token counters and ids that must survive the
    /// content pass untouched.
    #[test]
    fn protocol_fields_survive_redaction() {
        let sse = "event: message_delta\ndata: {\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"type\":\"message_delta\",\"usage\":{\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0,\"input_tokens\":9,\"output_tokens\":6}}\n\n";
        let request = json!({
            "model": "m", "max_tokens": 64, "stream": true,
            "messages": [{"role": "user", "content": "hi"}],
            "tools": [{"name": "get_weather", "input_schema": {"type": "object"}}]
        });
        let mut c = cassette_with(
            RecordedBody::Chunks {
                chunks: vec![
                    Chunk::from_bytes(&sse.as_bytes()[..40], 0),
                    Chunk::from_bytes(&sse.as_bytes()[40..], 2),
                ],
                end: StreamEnd::Clean,
            },
            request,
        );
        let before = c.clone();
        let redactor = Redactor::new().unwrap();
        redactor.register_secret(DUMMY);
        assert_eq!(redact(&mut c, &redactor), 0);
        assert_eq!(c, before);
        assert!(leaks(&c, &redactor, &[DUMMY]).is_empty());

        let mut json_body = cassette_with(
            RecordedBody::Json {
                json: json!({"id": "msg_1", "usage": {"input_tokens": 9, "output_tokens": 6},
                             "content": [{"type": "tool_use", "id": "toolu_1", "name": "t",
                                          "input": {"city": "Oslo"}}]}),
            },
            json!({"model": "m"}),
        );
        let before = json_body.clone();
        assert_eq!(redact(&mut json_body, &redactor), 0);
        assert_eq!(json_body, before);
    }

    #[test]
    fn a_secret_split_across_chunks_is_redacted() {
        let body = format!("data: {{\"text\":\"the key is {DUMMY} ok\"}}\n\n");
        let cut = body.find("key-for").unwrap();
        let mut c = cassette_with(
            RecordedBody::Chunks {
                chunks: vec![
                    Chunk::from_bytes(&body.as_bytes()[..cut], 1),
                    Chunk::from_bytes(&body.as_bytes()[cut..], 2),
                ],
                end: StreamEnd::Clean,
            },
            json!({"messages": [{"role": "user", "content": format!("echo {DUMMY}")}]}),
        );
        let redactor = Redactor::new().unwrap();
        redactor.register_secret(DUMMY);
        assert!(!leaks(&c, &redactor, &[DUMMY]).is_empty());
        assert_eq!(
            redact(&mut c, &redactor),
            2,
            "request body and response body"
        );
        assert_eq!(c.exchanges[0].meta.redacted_fields, 2);
        let text = c.to_json().unwrap();
        assert!(!text.contains(DUMMY));
        assert!(text.contains(REDACTED));
        let RecordedBody::Chunks { chunks, .. } = c.exchanges[0].response.body().unwrap() else {
            panic!("chunks expected")
        };
        assert_eq!(chunks.len(), 1, "a redacted body is one chunk");
        assert_eq!(chunks[0].delay_ms, 3);
        // Idempotent, and clean afterwards.
        assert_eq!(redact(&mut c, &redactor), 0);
        assert!(leaks(&c, &redactor, &[DUMMY]).is_empty());
    }

    /// A reasoning signature as a proxy emits it: one long opaque token.
    fn signature() -> String {
        format!(
            "ccp:test:v1:{}:{}",
            "cnNfMDA5".repeat(9),
            "gAAAAABr-_Zz".repeat(20)
        )
    }

    #[test]
    fn opaque_tokens_get_a_stable_placeholder() {
        let sig = signature();
        let text = format!("{{\"signature\":\"{sig}\",\"text\":\"plain words stay\"}}");
        let (clean, n) = scrub_opaque(&text).unwrap();
        assert_eq!(n, 1);
        assert!(!clean.contains("gAAAAAB"));
        assert!(clean.contains(&opaque_placeholder(&sig)));
        assert!(clean.contains("plain words stay"));
        assert_eq!(opaque_placeholder(&sig).len(), 23);
        // Deterministic and idempotent.
        assert_eq!(scrub_opaque(&text).unwrap().0, clean);
        assert!(scrub_opaque(&clean).is_none());
        // Ordinary protocol values are shorter than the threshold.
        assert!(scrub_opaque("msg_b889251806f944c09529ff153793e4d8").is_none());
        assert!(scrub_opaque("toolu_01A09q90qw90lq917835lq9 and some prose").is_none());
    }

    #[test]
    fn opaque_scrub_keeps_chunk_boundaries_and_round_trips_consistently() {
        let sig = signature();
        let body = format!("data: {{\"signature\":\"{sig}\"}}\n\ndata: {{\"x\":1}}\n\n");
        let bytes = body.as_bytes();
        let token_at = body.find(&sig).unwrap();
        // Boundaries: before the token, inside it (twice), after it.
        let cuts = [5, token_at + 10, token_at + 40, token_at + sig.len() + 4];
        let mut chunks = Vec::new();
        let mut from = 0;
        for (i, cut) in cuts.iter().enumerate() {
            chunks.push(Chunk::from_bytes(&bytes[from..*cut], (i as u64 + 1) * 10));
            from = *cut;
        }
        chunks.push(Chunk::from_bytes(&bytes[from..], 50));
        let mut c = cassette_with(
            RecordedBody::Chunks {
                chunks,
                end: StreamEnd::Clean,
            },
            // The next request sends the signature back.
            json!({"messages": [{"role": "assistant", "content": [
                {"type": "thinking", "thinking": "", "signature": sig}]}]}),
        );
        let redactor = Redactor::new().unwrap();
        assert_eq!(redact(&mut c, &redactor), 2);
        assert_eq!(c.exchanges[0].meta.opaque_tokens_scrubbed, 2);
        assert_eq!(c.exchanges[0].meta.redacted_fields, 0);

        let placeholder = opaque_placeholder(&sig);
        let expected = body.replace(&sig, &placeholder);
        let RecordedBody::Chunks { chunks, .. } = c.exchanges[0].response.body().unwrap() else {
            panic!("chunks expected")
        };
        let texts: Vec<&str> = chunks.iter().map(|c| c.text.as_deref().unwrap()).collect();
        assert_eq!(texts.concat(), expected);
        // The boundary before the token is where it was; the two inside it collapsed
        // onto the end of the placeholder (one chunk vanished, its delay carried over);
        // the one after it kept its distance from the token.
        assert_eq!(texts[0], "data:");
        assert!(texts[1].ends_with(&placeholder));
        assert_eq!(texts[2], "\"}\n\n");
        assert_eq!(texts.len(), 4);
        let delays: Vec<u64> = chunks.iter().map(|c| c.delay_ms).collect();
        assert_eq!(delays, [10, 20, 30 + 40, 50]);
        // The request carries the same placeholder, so the round trip still lines up.
        assert!(c.to_json().unwrap().matches(&placeholder).count() == 2);
        assert_eq!(redact(&mut c, &redactor), 0, "idempotent");
        assert!(leaks(&c, &redactor, &[]).is_empty());
    }

    #[test]
    fn long_error_messages_are_cut_and_flagged() {
        let long = "Unknown model. Supported: ".to_owned() + &"model-a, ".repeat(100);
        let mut c = cassette_with(
            RecordedBody::Json {
                json: json!({"type": "error", "error": {"type": "invalid_request_error", "message": long}}),
            },
            json!({}),
        );
        assert_eq!(
            truncate_error_messages(&mut c, 80),
            0,
            "status 200 is left alone"
        );
        if let RecordedResponse::Http { status, .. } = &mut c.exchanges[0].response {
            *status = 400;
        }
        assert_eq!(truncate_error_messages(&mut c, 80), 1);
        assert!(c.exchanges[0].meta.error_message_truncated);
        let RecordedBody::Json { json } = c.exchanges[0].response.body().unwrap() else {
            panic!("json expected")
        };
        let message = json["error"]["message"].as_str().unwrap();
        assert!(message.starts_with("Unknown model. Supported: model-a"));
        assert!(message.ends_with("characters removed]"));
        assert!(message.len() < 160);
        assert_eq!(json["error"]["type"], "invalid_request_error");
    }

    #[test]
    fn leaks_reports_locations_not_values() {
        let mut c = cassette_with(RecordedBody::Empty, json!({}));
        c.exchanges[0]
            .request
            .headers
            .insert("authorization".into(), format!("Bearer {DUMMY}"));
        if let RecordedResponse::Http { headers, .. } = &mut c.exchanges[0].response {
            headers.insert("set-cookie".into(), "a=b".into());
        }
        let findings = leaks(&c, &Redactor::new().unwrap(), &[DUMMY]);
        assert!(findings.iter().any(|f| f.contains("`authorization`")));
        assert!(findings.iter().any(|f| f.contains("`set-cookie`")));
        assert!(findings.iter().any(|f| f.contains("forbidden literal #0")));
        assert!(findings.iter().all(|f| !f.contains(DUMMY)));
    }
}
