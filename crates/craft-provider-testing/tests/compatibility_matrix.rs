//! The provider compatibility matrix (PRD 03 §7, §14.4):
//! `docs/development/provider-compatibility.md`.
//!
//! Two kinds of tests live here:
//!
//! * the tests that fill the matrix cells no other suite covered, at both layers
//!   (`MockedTransport`: `mt_*`; `MockedProviderServer` + the real `ReqwestTransport`:
//!   `srv_*`): endpoint construction from base URLs with and without path prefixes and
//!   trailing slashes, authentication headers present and absent, call deadlines,
//!   already-cancelled contexts and transport-failure mapping;
//! * [`the_matrix_names_only_tests_that_exist`], which parses the matrix and fails when
//!   a cell names a test that does not exist, or when a supported capability is not
//!   backed at both layers.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod server_support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use craft_domain::names::ModelId;
use craft_provider::{
    AnthropicProvider, AuthScheme, CallContext, ChatRequest, Message, OpenAiCompatibleProvider,
    Provider, ProviderErrorKind, Timeouts,
};
use craft_provider_testing::common::{ResponseSpec, TransportFailure};
use craft_provider_testing::fixtures::transport_support::json_fixture_response;
use craft_provider_testing::server::MockedProviderServer;
use craft_provider_testing::server::emulation::{self, Reply};
use craft_provider_testing::transport::MockedTransport;
use server_support::{KEY, chat_request, ctx, transport, within};

// ---------------------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flavor {
    OpenAi,
    Anthropic,
}

const FLAVORS: [Flavor; 2] = [Flavor::OpenAi, Flavor::Anthropic];

/// The chat route below a base URL.
fn chat_suffix(f: Flavor) -> &'static str {
    match f {
        Flavor::OpenAi => "chat/completions",
        Flavor::Anthropic => "messages",
    }
}

fn adapter(
    f: Flavor,
    base_url: &str,
    transport: Arc<dyn craft_provider::HttpTransport>,
    timeouts: Timeouts,
) -> Arc<dyn Provider> {
    match f {
        Flavor::OpenAi => Arc::new(
            OpenAiCompatibleProvider::builder()
                .api_key(KEY)
                .base_url(base_url)
                .timeouts(timeouts)
                .transport(transport)
                .build()
                .unwrap(),
        ),
        Flavor::Anthropic => Arc::new(
            AnthropicProvider::builder()
                .api_key(KEY)
                .base_url(base_url)
                .timeouts(timeouts)
                .transport(transport)
                .build()
                .unwrap(),
        ),
    }
}

fn ok_body(f: Flavor) -> ResponseSpec {
    let reply = Reply::text("ok");
    match f {
        Flavor::OpenAi => emulation::openai::chat_completion(&reply, "mock-model"),
        Flavor::Anthropic => emulation::anthropic::message(&reply, "mock-model"),
    }
}

fn mocked(spec: ResponseSpec) -> MockedTransport {
    MockedTransport::builder().respond_with(spec).build()
}

/// Base URL spellings that must all reach `<prefix>/<route>`: with and without a
/// trailing slash, at the root `/v1` and below a gateway path prefix.
const BASE_URL_FORMS: [(&str, &str); 4] = [
    ("/v1", "/v1"),
    ("/v1/", "/v1"),
    ("/gateway/tenant-a/v1", "/gateway/tenant-a/v1"),
    ("/gateway/tenant-a/v1/", "/gateway/tenant-a/v1"),
];

fn short_timeouts(response: Duration, total: Option<Duration>) -> Timeouts {
    Timeouts {
        response,
        stream_idle: Duration::from_secs(30),
        total,
    }
}

fn request() -> ChatRequest {
    ChatRequest::new(
        ModelId::new("mock-model").unwrap(),
        vec![Message::user("hi")],
    )
}

// ---------------------------------------------------------------------------------------
// Endpoint construction
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn mt_endpoint_is_built_from_every_base_url_form() {
    for f in FLAVORS {
        for (suffix, prefix) in BASE_URL_FORMS {
            let t = mocked(ok_body(f));
            let base = format!("https://gw.example.test{suffix}");
            let p = adapter(f, &base, Arc::new(t.clone()), Timeouts::default());
            p.complete(request(), &CallContext::new()).await.unwrap();
            let sent = t.last_request().unwrap();
            assert_eq!(
                sent.url().as_str(),
                format!("https://gw.example.test{prefix}/{}", chat_suffix(f)),
                "{f:?} base_url {base}"
            );
            assert!(sent.url().query().is_none(), "{f:?}: no stray query");
        }
    }
}

#[tokio::test]
async fn srv_endpoint_is_built_from_every_base_url_form() {
    for f in FLAVORS {
        for (suffix, prefix) in BASE_URL_FORMS {
            let path = format!("{prefix}/{}", chat_suffix(f));
            let server = MockedProviderServer::builder()
                .route("POST", &path)
                .respond_with(ok_body(f))
                .build()
                .await
                .unwrap();
            let p = adapter(f, &server.url(suffix), transport(), Timeouts::default());
            let r = within(p.complete(chat_request("hi"), &ctx()))
                .await
                .unwrap();
            assert_eq!(r.text(), "ok", "{f:?} {suffix}");
            server.assert_request_count(1);
            server.request(0).assert_method("POST").assert_path(&path);
            server.assert_no_unmatched_requests();
            within(server.shutdown()).await;
        }
    }
}

/// OpenAI-compatible endpoints may need a fixed query (Azure `api-version`) and a
/// custom key header; both survive a path prefix over real HTTP.
#[tokio::test]
async fn srv_openai_query_and_custom_auth_header_over_http() {
    let server = MockedProviderServer::builder()
        .route("POST", "/openai/deployments/d1/chat/completions")
        .respond_with(ok_body(Flavor::OpenAi))
        .build()
        .await
        .unwrap();
    let p = OpenAiCompatibleProvider::builder()
        .api_key(KEY)
        .auth(AuthScheme::Header {
            name: "api-key".into(),
            prefix: None,
        })
        .base_url(server.url("/openai/deployments/d1/"))
        .query("api-version", "2024-10-21")
        .transport(transport())
        .build()
        .unwrap();
    within(p.complete(chat_request("hi"), &ctx()))
        .await
        .unwrap();
    server
        .request(0)
        .assert_path("/openai/deployments/d1/chat/completions")
        .assert_query("api-version", "2024-10-21")
        .assert_api_key("api-key", KEY);
    assert!(
        server
            .last_request()
            .unwrap()
            .header("authorization")
            .is_none(),
        "a custom key header replaces the bearer token"
    );
    within(server.shutdown()).await;
}

// ---------------------------------------------------------------------------------------
// Authentication
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn mt_auth_headers_are_present_exactly_as_the_provider_expects() {
    for f in FLAVORS {
        let t = mocked(ok_body(f));
        let p = adapter(
            f,
            "https://gw.example.test/v1",
            Arc::new(t.clone()),
            Timeouts::default(),
        );
        p.complete(request(), &CallContext::new()).await.unwrap();
        let sent = t.last_request().unwrap();
        match f {
            Flavor::OpenAi => {
                assert_eq!(
                    sent.header("authorization").map(|h| h.expose().to_owned()),
                    Some(format!("Bearer {KEY}"))
                );
                assert!(sent.header("x-api-key").is_none());
            }
            Flavor::Anthropic => {
                assert_eq!(
                    sent.header("x-api-key").map(|h| h.expose().to_owned()),
                    Some(KEY.to_owned())
                );
                assert!(sent.header("authorization").is_none());
                assert!(sent.header("anthropic-version").is_some());
            }
        }
    }
}

#[tokio::test]
async fn mt_keyless_endpoint_sends_no_credentials() {
    let t = mocked(ok_body(Flavor::OpenAi));
    let p = OpenAiCompatibleProvider::local_builder()
        .transport(Arc::new(t.clone()))
        .build()
        .unwrap();
    p.complete(request(), &CallContext::new()).await.unwrap();
    let sent = t.last_request().unwrap();
    for h in ["authorization", "x-api-key", "api-key"] {
        assert!(sent.header(h).is_none(), "{h} sent by a keyless adapter");
    }
}

#[tokio::test]
async fn srv_auth_headers_present_and_absent_over_http() {
    for f in FLAVORS {
        let server = match f {
            Flavor::OpenAi => MockedProviderServer::builder().openai(),
            Flavor::Anthropic => MockedProviderServer::builder().anthropic(),
        }
        .require_api_key(KEY)
        .respond_with_text("ok")
        .build()
        .await
        .unwrap();
        let p = adapter(f, &server.url("/v1"), transport(), Timeouts::default());
        within(p.complete(chat_request("hi"), &ctx()))
            .await
            .unwrap();
        let sent = server.last_request().unwrap();
        match f {
            Flavor::OpenAi => {
                server.request(0).assert_bearer_token(KEY);
                assert!(sent.header("x-api-key").is_none());
            }
            Flavor::Anthropic => {
                server.request(0).assert_api_key("x-api-key", KEY);
                assert!(sent.header("authorization").is_none());
            }
        }
        within(server.shutdown()).await;
    }

    // Keyless (local) OpenAI-compatible endpoint: nothing credential-like on the wire.
    let server = MockedProviderServer::builder()
        .openai()
        .respond_with_text("ok")
        .build()
        .await
        .unwrap();
    let p = OpenAiCompatibleProvider::local_builder()
        .base_url(server.openai_base_url())
        .transport(transport())
        .build()
        .unwrap();
    within(p.complete(chat_request("hi"), &ctx()))
        .await
        .unwrap();
    let sent = server.last_request().unwrap();
    for h in ["authorization", "x-api-key", "api-key"] {
        assert!(sent.header(h).is_none(), "{h} sent by a keyless adapter");
    }
    within(server.shutdown()).await;
}

// ---------------------------------------------------------------------------------------
// Timeouts
// ---------------------------------------------------------------------------------------

/// The adapter's overall limit for a buffered call (`Timeouts::total`) and the call's
/// own deadline both end a call whose answer never comes.
#[tokio::test(start_paused = true)]
async fn mt_call_deadlines_are_honoured() {
    for f in FLAVORS {
        let late = ok_body(f).delayed(Duration::from_secs(600));
        let t = mocked(late.clone());
        let p = adapter(
            f,
            "https://gw.example.test/v1",
            Arc::new(t),
            short_timeouts(Duration::from_secs(300), Some(Duration::from_secs(5))),
        );
        let started = tokio::time::Instant::now();
        let e = p
            .complete(request(), &CallContext::new())
            .await
            .unwrap_err();
        assert!(matches!(e.kind(), ProviderErrorKind::Timeout), "{f:?}: {e}");
        assert!(started.elapsed() <= Duration::from_secs(6), "{f:?}");

        let t = mocked(late);
        let p = adapter(
            f,
            "https://gw.example.test/v1",
            Arc::new(t),
            Timeouts::default(),
        );
        let ctx = CallContext::new().with_timeout(Duration::from_secs(2));
        let e = p.complete(request(), &ctx).await.unwrap_err();
        assert!(matches!(e.kind(), ProviderErrorKind::Timeout), "{f:?}: {e}");
        assert!(started.elapsed() <= Duration::from_secs(9), "{f:?}");
    }
}

/// Response-head timeout, total limit and the call deadline through the real
/// `ReqwestTransport` against a server that answers too late.
#[tokio::test]
async fn srv_timeouts_over_http() {
    for f in FLAVORS {
        let path = format!("/v1/{}", chat_suffix(f));
        let server = MockedProviderServer::builder()
            .route("POST", &path)
            .respond_with(ok_body(f).delayed(Duration::from_secs(30)))
            .build()
            .await
            .unwrap();
        for (what, timeouts, ctx) in [
            (
                "response head",
                short_timeouts(Duration::from_millis(100), None),
                CallContext::new(),
            ),
            (
                "total",
                short_timeouts(Duration::from_secs(30), Some(Duration::from_millis(100))),
                CallContext::new(),
            ),
            (
                "call deadline",
                short_timeouts(Duration::from_secs(30), None),
                CallContext::new().with_timeout(Duration::from_millis(100)),
            ),
        ] {
            let p = adapter(f, &server.url("/v1"), transport(), timeouts);
            let started = std::time::Instant::now();
            let e = within(p.complete(chat_request("hi"), &ctx))
                .await
                .unwrap_err();
            assert!(
                matches!(e.kind(), ProviderErrorKind::Timeout),
                "{f:?} {what}: {e}"
            );
            assert!(e.is_retryable(), "{f:?} {what}");
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "{f:?} {what}: {:?}",
                started.elapsed()
            );
        }
        within(server.shutdown_within(Duration::from_millis(100))).await;
    }
}

// ---------------------------------------------------------------------------------------
// Cancellation and transport failures
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn mt_cancelled_context_never_reaches_the_transport() {
    for f in FLAVORS {
        let t = mocked(ok_body(f));
        let p = adapter(
            f,
            "https://gw.example.test/v1",
            Arc::new(t.clone()),
            Timeouts::default(),
        );
        let ctx = CallContext::new();
        ctx.cancel.cancel();
        let e = p.complete(request(), &ctx).await.unwrap_err();
        assert!(e.is_cancelled(), "{f:?}");
        let e = p.stream(request(), &ctx).await.unwrap_err();
        assert!(e.is_cancelled(), "{f:?}");
        assert_eq!(t.request_count(), 0, "{f:?}");
    }
}

#[tokio::test]
async fn srv_cancelled_context_never_reaches_the_server() {
    for f in FLAVORS {
        let server = MockedProviderServer::builder()
            .route("POST", &format!("/v1/{}", chat_suffix(f)))
            .respond_with(ok_body(f))
            .build()
            .await
            .unwrap();
        let p = adapter(f, &server.url("/v1"), transport(), Timeouts::default());
        let ctx = CallContext::new();
        ctx.cancel.cancel();
        assert!(
            within(p.complete(chat_request("hi"), &ctx))
                .await
                .unwrap_err()
                .is_cancelled()
        );
        assert!(
            within(p.stream(chat_request("hi"), &ctx))
                .await
                .unwrap_err()
                .is_cancelled()
        );
        assert_eq!(server.request_count(), 0, "{f:?}");
        assert_eq!(
            server.accepted_connections(),
            0,
            "{f:?}: not even a connection"
        );
        within(server.shutdown()).await;
    }
}

/// Cancelling while waiting for the response head ends the call at once.
#[tokio::test]
async fn srv_cancellation_while_waiting_for_the_head_is_prompt() {
    for f in FLAVORS {
        let server = MockedProviderServer::builder()
            .route("POST", &format!("/v1/{}", chat_suffix(f)))
            .respond_with(ok_body(f).delayed(Duration::from_secs(30)))
            .build()
            .await
            .unwrap();
        let p = adapter(f, &server.url("/v1"), transport(), Timeouts::default());
        let ctx = CallContext::new();
        let cancel = ctx.cancel.clone();
        let call = tokio::spawn(async move { p.complete(chat_request("hi"), &ctx).await });
        server.wait_for_request().await;
        let started = std::time::Instant::now();
        cancel.cancel();
        let e = within(call).await.unwrap().unwrap_err();
        assert!(e.is_cancelled(), "{f:?}: {e}");
        assert!(started.elapsed() < Duration::from_secs(2), "{f:?}");
        within(server.shutdown_within(Duration::from_millis(100))).await;
    }
}

#[tokio::test]
async fn mt_transport_failures_map_to_provider_errors() {
    for f in FLAVORS {
        for (failure, label) in [
            (TransportFailure::ConnectionRefused, "network"),
            (TransportFailure::io("reset"), "network"),
            (TransportFailure::timeout(), "timeout"),
            (TransportFailure::Cancelled, "cancelled"),
        ] {
            let t = MockedTransport::builder()
                .respond_with_error(failure.clone())
                .build();
            let p = adapter(
                f,
                "https://gw.example.test/v1",
                Arc::new(t),
                Timeouts::default(),
            );
            let e = p
                .complete(request(), &CallContext::new())
                .await
                .unwrap_err();
            assert_eq!(e.kind().label(), label, "{f:?} {failure:?}");
            assert_eq!(e.provider(), Some(p.id().as_str()), "{f:?}");
        }
    }
}

/// A fixture error body through `MockedTransport` keeps the provider's request id
/// from the headers (parity with the server layer's `request-id` header).
#[tokio::test]
async fn mt_error_responses_keep_the_request_id() {
    for (f, fixture, header) in [
        (Flavor::OpenAi, "error_server.json", "x-request-id"),
        (Flavor::Anthropic, "error_api.json", "request-id"),
    ] {
        let provider_name = match f {
            Flavor::OpenAi => "openai",
            Flavor::Anthropic => "anthropic",
        };
        let spec = json_fixture_response(provider_name, fixture, 500)
            .unwrap()
            .with_header(header, "req_fixture_1");
        let t = mocked(spec);
        let p = adapter(
            f,
            "https://gw.example.test/v1",
            Arc::new(t),
            Timeouts::default(),
        );
        let e = p
            .complete(request(), &CallContext::new())
            .await
            .unwrap_err();
        assert!(matches!(
            e.kind(),
            ProviderErrorKind::Server { status: 500 }
        ));
        assert!(e.request_id().is_some(), "{f:?}");
    }
}

// ---------------------------------------------------------------------------------------
// The matrix document
// ---------------------------------------------------------------------------------------

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

/// Test sources a matrix cell may name, by file stem.
fn test_sources(root: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for dir in [
        "crates/craft-provider/tests",
        "crates/craft-provider-testing/tests",
        "crates/craft-runtime/tests",
    ] {
        for entry in std::fs::read_dir(root.join(dir)).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "rs") {
                let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
                let previous = out.insert(stem.clone(), std::fs::read_to_string(&path).unwrap());
                assert!(previous.is_none(), "two test files are named {stem}.rs");
            }
        }
    }
    out
}

/// Whether `source` defines a test named `name`: a plain `fn`, or a test declared
/// through a `scenario!(name, ...)`-style macro.
fn defines_test(source: &str, name: &str) -> bool {
    source.contains(&format!("fn {name}("))
        || source.contains(&format!("fn {name}<"))
        || source.contains(&format!("scenario!({name},"))
        || source.contains(&format!("scenario!(\n    {name},"))
}

/// The `` `file::test` `` references of one cell.
fn references(cell: &str) -> Vec<(String, String)> {
    cell.split('`')
        .skip(1)
        .step_by(2)
        .filter_map(|r| {
            let (file, test) = r.split_once("::")?;
            Some((file.trim().to_owned(), test.trim().to_owned()))
        })
        .collect()
}

#[test]
fn the_matrix_names_only_tests_that_exist() {
    let root = repo_root();
    let doc = std::fs::read_to_string(root.join("docs/development/provider-compatibility.md"))
        .expect("docs/development/provider-compatibility.md");
    let sources = test_sources(&root);

    const CAPABILITIES: [&str; 13] = [
        "Authentication",
        "Endpoint construction",
        "Request serialization",
        "Response deserialization",
        "Text completion",
        "Tool calls",
        "Streaming",
        "Streaming tool calls",
        "Usage extraction",
        "Finish-reason mapping",
        "Error parsing",
        "Timeout behaviour",
        "Cancellation",
    ];
    let mut rows = Vec::new();
    for line in doc.lines() {
        let cells: Vec<&str> = line
            .trim()
            .trim_matches('|')
            .split('|')
            .map(str::trim)
            .collect();
        if cells.len() != 6 || !CAPABILITIES.contains(&cells[0]) {
            continue;
        }
        rows.push(cells);
    }
    let mut missing = Vec::new();
    let mut seen = BTreeMap::new();
    for cells in &rows {
        let (capability, provider, supported) = (cells[0], cells[1], cells[2]);
        assert!(
            matches!(provider, "anthropic" | "openai_compatible"),
            "unknown provider column {provider:?}"
        );
        *seen.entry((capability, provider)).or_insert(0) += 1;
        for (layer, cell) in [
            ("MockedTransport", cells[3]),
            ("MockedProviderServer", cells[4]),
            ("live-recorded", cells[5]),
        ] {
            let refs = references(cell);
            if supported.starts_with("Yes") && layer != "live-recorded" {
                assert!(
                    !refs.is_empty(),
                    "{capability} / {provider}: a supported capability needs a {layer} test"
                );
            }
            for (file, test) in refs {
                match sources.get(&file) {
                    Some(src) if defines_test(src, &test) => {}
                    Some(_) => missing.push(format!("{capability} / {provider}: {file}::{test}")),
                    None => missing.push(format!("{capability} / {provider}: no file {file}.rs")),
                }
            }
        }
    }
    assert!(
        missing.is_empty(),
        "the matrix names tests that do not exist:\n{}",
        missing.join("\n")
    );
    for capability in CAPABILITIES {
        for provider in ["anthropic", "openai_compatible"] {
            assert_eq!(
                seen.get(&(capability, provider)),
                Some(&1),
                "the matrix needs exactly one row for {capability} / {provider}"
            );
        }
    }
}

#[test]
fn the_matrix_check_rejects_a_missing_test() {
    let sources = BTreeMap::from([(
        "server_adapters".to_owned(),
        "scenario!(streaming_text, |f| {})\nasync fn usage_is_extracted() {}".to_owned(),
    )]);
    let cell = "`server_adapters::streaming_text`, `server_adapters::usage_is_extracted`, `server_adapters::no_such_test`";
    let refs = references(cell);
    assert_eq!(refs.len(), 3);
    let found: Vec<bool> = refs
        .iter()
        .map(|(f, t)| defines_test(&sources[f], t))
        .collect();
    assert_eq!(found, vec![true, true, false]);
}
