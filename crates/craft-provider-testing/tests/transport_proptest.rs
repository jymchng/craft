//! Property tests: arbitrary requests and arbitrary matchers never panic the mock.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common_support;

use bytes::Bytes;
use craft_provider::{CallContext, HttpMethod, HttpRequest, HttpTransport, RequestBody};
use craft_provider_testing::common::{
    Diagnostics, IncomingRequest, RequestMatcher, ResponseSpec, SseEvent, glob_match,
    json_subset_diff,
};
use craft_provider_testing::transport::MockedTransport;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::sync::OnceLock;
use url::Url;

static DIAG: OnceLock<Diagnostics> = OnceLock::new();

fn arb_json() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|n| json!(n)),
        "[ -~]{0,12}".prop_map(Value::String),
    ];
    leaf.prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
            prop::collection::btree_map("[a-z]{1,4}", inner, 0..4)
                .prop_map(|m| Value::Object(m.into_iter().collect())),
        ]
    })
}

fn arb_method() -> impl Strategy<Value = HttpMethod> {
    prop_oneof![
        Just(HttpMethod::Get),
        Just(HttpMethod::Post),
        Just(HttpMethod::Delete)
    ]
}

fn arb_request() -> impl Strategy<Value = HttpRequest> {
    (
        arb_method(),
        "[a-z0-9/_.-]{0,24}",
        prop::option::of("[ -~]{0,30}"),
        prop::collection::vec(("[A-Za-z-]{1,12}", "[ -~]{0,20}"), 0..5),
        prop_oneof![
            Just(RequestBody::Empty),
            prop::collection::vec(any::<u8>(), 0..64)
                .prop_map(|b| RequestBody::Bytes(Bytes::from(b))),
            arb_json().prop_map(RequestBody::Json),
        ],
    )
        .prop_map(|(method, path, query, headers, body)| {
            let mut url = Url::parse("https://api.example.test/").unwrap();
            url.set_path(&path);
            url.set_query(query.as_deref());
            let mut req = HttpRequest::new(method, url);
            for (k, v) in headers {
                // Header names can be invalid for real HTTP; the mock must still cope.
                req.headers.append(&k, v);
            }
            req.body = body;
            req
        })
}

fn arb_matcher() -> impl Strategy<Value = RequestMatcher> {
    (
        prop::option::of("[A-Za-z]{0,5}"),
        prop::option::of("[a-z/*?]{0,10}"),
        prop::option::of(("[a-z]{1,4}", "[ -~]{0,5}")),
        prop::option::of(arb_json()),
        prop::option::of(arb_json()),
        prop::option::of("[/a-z0-9]{0,8}"),
    )
        .prop_map(|(m, glob, header, contains, equal, ptr)| {
            let mut matcher = RequestMatcher::new();
            if let Some(m) = m {
                matcher = matcher.method(m);
            }
            if let Some(g) = glob {
                matcher = matcher.path_glob(g);
            }
            if let Some((k, v)) = header {
                matcher = matcher.header(k, v);
            }
            if let Some(c) = contains {
                matcher = matcher.json_body_contains(c);
            }
            if let Some(e) = equal {
                matcher = matcher.json_body(e);
            }
            if let Some(p) = ptr {
                matcher = matcher.json_pointer(p, json!(1));
            }
            matcher
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Strict, permissive and matcher-equipped mocks never panic on arbitrary requests.
    #[test]
    fn arbitrary_requests_never_panic_the_mock(
        reqs in prop::collection::vec(arb_request(), 1..8),
        matcher in arb_matcher(),
    ) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        rt.block_on(async {
            let strict = MockedTransport::builder().build();
            let permissive = MockedTransport::builder().permissive().build();
            let with_expect = MockedTransport::builder()
                .expect_request().matching(matcher.clone()).at_least(0)
                    .respond_with(ResponseSpec::json(200, json!({})))
                .respond_with_sse([SseEvent::done()])
                .build();
            for req in &reqs {
                for t in [&strict, &permissive, &with_expect] {
                    // Any outcome is fine; panicking is not.
                    if let Ok(resp) = t.send(req.clone(), &CallContext::new()).await {
                        let _ = resp.collect_body(1 << 16).await;
                    }
                }
            }
            prop_assert_eq!(strict.request_count(), reqs.len());
            prop_assert_eq!(permissive.request_count(), reqs.len());
            prop_assert_eq!(permissive.unmatched_requests().len(), reqs.len());
            // Diagnostics over everything recorded never panic either.
            let diag = DIAG.get_or_init(|| Diagnostics::new().with_bodies());
            for r in strict.received_requests() {
                let _ = diag.render_request(&r);
                let _ = format!("{r:?} {r}");
            }
            for e in strict.mock_errors() {
                let _ = diag.render_error(&e);
            }
            // Sequence numbers are gap-free per mock.
            let seqs: Vec<u64> = with_expect.received_requests().iter().map(|r| r.sequence()).collect();
            prop_assert_eq!(seqs, (0..reqs.len() as u64).collect::<Vec<_>>());
            Ok(())
        })?;
    }

    /// Matching and explaining agree and never panic.
    #[test]
    fn matches_agrees_with_explain(req in arb_request(), matcher in arb_matcher()) {
        let incoming = IncomingRequest::from_http(&req).unwrap();
        let rec = incoming.record(0, std::time::Duration::ZERO);
        prop_assert_eq!(matcher.matches(&rec), matcher.explain(&rec).is_match());
        let _ = matcher.describe();
    }

    /// A JSON value always contains itself and the empty object/array subsets of itself.
    #[test]
    fn json_subset_is_reflexive_and_monotone(v in arb_json()) {
        prop_assert!(json_subset_diff(&v, &v, "").is_none());
        if let Value::Object(_) = &v {
            let empty = json!({});
            prop_assert!(json_subset_diff(&empty, &v, "").is_none());
        }
        if let Value::Array(_) = &v {
            let empty = json!([]);
            prop_assert!(json_subset_diff(&empty, &v, "").is_none());
        }
    }

    /// Glob matching never panics and `**` matches everything.
    #[test]
    fn glob_never_panics(pattern in "[a-z/*?.]{0,12}", text in "[a-z/.]{0,16}") {
        let _ = glob_match(&pattern, &text);
        prop_assert!(glob_match("**", &text));
        prop_assert!(glob_match(&text.replace(['*', '?'], "x"), &text.replace(['*', '?'], "x")));
    }
}
