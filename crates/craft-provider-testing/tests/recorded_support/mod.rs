//! Shared helpers of the `recorded_*` integration tests: loading the committed
//! cassettes and goldens, and building the production adapter over a replay.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::Arc;

use craft_provider::{AnthropicProvider, HttpTransport, ReqwestTransport};
use craft_provider_testing::recording::{Cassette, Golden, REPLAY_API_KEY};
use craft_provider_testing::server::MockedProviderServer;

/// Every scenario that must be present under `fixtures/recorded/anthropic/`, sorted.
/// A missing or an extra file fails `load_all`, so a cassette cannot silently vanish
/// from (or sneak into) the suite.
pub const SCENARIOS: [&str; 12] = [
    "error_unknown_model",
    "error_wrong_path",
    "lenient_validation",
    "max_tokens",
    "multi_tool_calls",
    "multi_turn_system",
    "text_complete",
    "text_stream",
    "timeout_idle",
    "timeout_response",
    "tool_call_roundtrip",
    "tool_call_stream",
];

/// Scenarios whose recording holds a client-side transport failure. They replay
/// through `MockedTransport` only (a server cannot make its client time out).
pub const TRANSPORT_ONLY: [&str; 2] = ["timeout_idle", "timeout_response"];

pub fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/recorded/anthropic")
}

/// A committed cassette with its golden.
pub struct Fixture {
    pub name: String,
    pub cassette: Cassette,
    pub golden: Golden,
    /// The files exactly as committed.
    pub cassette_text: String,
    pub golden_text: String,
}

impl Fixture {
    pub fn load(name: &str) -> Self {
        let dir = fixture_dir();
        let cassette_text =
            std::fs::read_to_string(dir.join(format!("{name}.cassette.json"))).unwrap();
        let golden_text =
            std::fs::read_to_string(dir.join(format!("{name}.expected.json"))).unwrap();
        Self {
            name: name.to_owned(),
            cassette: Cassette::from_json(&cassette_text).unwrap(),
            golden: Golden::from_json(&golden_text).unwrap(),
            cassette_text,
            golden_text,
        }
    }

    /// Whether the cassette can be replayed over a socket.
    pub fn replays_over_http(&self) -> bool {
        !TRANSPORT_ONLY.contains(&self.name.as_str())
    }
}

/// All committed fixtures, in name order. Panics when the directory does not hold
/// exactly [`SCENARIOS`].
pub fn load_all() -> Vec<Fixture> {
    let mut on_disk: Vec<String> = std::fs::read_dir(fixture_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    on_disk.sort();
    let mut expected: Vec<String> = SCENARIOS
        .iter()
        .flat_map(|s| [format!("{s}.cassette.json"), format!("{s}.expected.json")])
        .collect();
    expected.sort();
    assert_eq!(
        on_disk, expected,
        "fixtures/recorded/anthropic does not hold exactly the expected scenarios"
    );
    SCENARIOS.iter().map(|s| Fixture::load(s)).collect()
}

/// The production adapter, configured as a replay needs it.
pub fn adapter(base_url: String, transport: Arc<dyn HttpTransport>) -> Arc<AnthropicProvider> {
    Arc::new(
        AnthropicProvider::builder()
            .api_key(REPLAY_API_KEY)
            .base_url(base_url)
            .transport(transport)
            .build()
            .unwrap(),
    )
}

/// The adapter over the production HTTP client, pointed at a replay server.
pub fn http_adapter(cassette: &Cassette, server: &MockedProviderServer) -> Arc<AnthropicProvider> {
    adapter(
        cassette.server_base_url(server),
        Arc::new(ReqwestTransport::new().unwrap()),
    )
}
