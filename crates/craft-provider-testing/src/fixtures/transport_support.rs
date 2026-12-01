//! Access to the realistic provider fixtures that live in `craft-provider`.
//!
//! The adapter fixtures (`crates/craft-provider/tests/fixtures/{openai,anthropic}/`) are
//! the single source of truth for provider wire formats. This module reads them at test
//! time instead of duplicating large JSON payloads, and turns them into
//! [`ResponseSpec`]s for [`MockedTransport`](crate::transport::MockedTransport).

use std::io;
use std::path::PathBuf;

use serde_json::Value;

use crate::common::ResponseSpec;

/// The directory holding `craft-provider`'s fixtures.
#[must_use]
pub fn provider_fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("craft-provider")
        .join("tests")
        .join("fixtures")
}

/// Reads `<provider>/<name>` (for example `openai`, `chat_basic.json`).
///
/// # Errors
/// The file cannot be read.
pub fn provider_fixture(provider: &str, name: &str) -> io::Result<Vec<u8>> {
    std::fs::read(provider_fixture_dir().join(provider).join(name))
}

/// Reads a fixture as UTF-8 text.
///
/// # Errors
/// The file cannot be read or is not UTF-8.
pub fn provider_fixture_text(provider: &str, name: &str) -> io::Result<String> {
    String::from_utf8(provider_fixture(provider, name)?)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Reads a fixture and parses it as JSON.
///
/// # Errors
/// The file cannot be read or is not valid JSON.
pub fn provider_fixture_json(provider: &str, name: &str) -> io::Result<Value> {
    serde_json::from_slice(&provider_fixture(provider, name)?)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// A JSON reply with the fixture bytes verbatim (so malformed fixtures stay malformed).
///
/// # Errors
/// The file cannot be read.
pub fn json_fixture_response(provider: &str, name: &str, status: u16) -> io::Result<ResponseSpec> {
    Ok(ResponseSpec::raw(status, provider_fixture(provider, name)?)
        .with_content_type("application/json"))
}

/// An SSE reply from an `.sse` fixture, delivered in chunks of `chunk_size` bytes.
///
/// # Errors
/// The file cannot be read.
pub fn sse_fixture_response(
    provider: &str,
    name: &str,
    chunk_size: usize,
) -> io::Result<ResponseSpec> {
    Ok(ResponseSpec::sse_body(
        provider_fixture(provider, name)?,
        chunk_size,
    ))
}
