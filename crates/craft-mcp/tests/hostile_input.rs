//! Property tests: nothing a server sends can panic the client.
//!
//! Arbitrary bytes go through the message parser, the SSE parser (via the
//! public HTTP path is not needed: the parser is exercised through framing
//! below), content mapping and the sanitizers; arbitrary JSON goes through
//! the result and capability parsers.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use craft_mcp::content::to_output;
use craft_mcp::jsonrpc::{json_depth_exceeds, parse_message};
use craft_mcp::naming::assign_names;
use craft_mcp::protocol::{CallToolResult, InitializeResult, McpContent, McpToolInfo};
use craft_mcp::sanitize::{multi_line, one_line, strip_controls};
use proptest::prelude::*;
use serde_json::Value;

fn arb_json() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(Value::from),
        any::<f64>()
            .prop_map(|f| serde_json::Number::from_f64(f).map_or(Value::Null, Value::Number)),
        ".{0,40}".prop_map(Value::String),
    ];
    leaf.prop_recursive(6, 64, 8, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..8).prop_map(Value::Array),
            prop::collection::btree_map(
                prop_oneof![
                    Just("type".to_owned()),
                    Just("text".to_owned()),
                    Just("content".to_owned()),
                    Just("isError".to_owned()),
                    Just("structuredContent".to_owned()),
                    Just("data".to_owned()),
                    Just("mimeType".to_owned()),
                    Just("resource".to_owned()),
                    Just("capabilities".to_owned()),
                    Just("tools".to_owned()),
                    ".{0,8}",
                ],
                inner,
                0..8
            )
            .prop_map(|m| Value::Object(m.into_iter().collect())),
        ]
    })
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, ..ProptestConfig::default() })]

    #[test]
    fn arbitrary_bytes_never_panic_the_parser(bytes in prop::collection::vec(any::<u8>(), 0..2048)) {
        let _ = parse_message(&bytes, 1024, 16);
        let _ = json_depth_exceeds(&bytes, 16);
        let text = String::from_utf8_lossy(&bytes);
        let _ = strip_controls(&text);
        let _ = one_line(&text, 50);
        let _ = multi_line(&text, 50);
    }

    #[test]
    fn json_shaped_garbage_never_panics(prefix in "[\\[{\"]{0,300}", body in ".{0,200}") {
        let s = format!("{prefix}{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{body}");
        let _ = parse_message(s.as_bytes(), 4096, 32);
    }

    #[test]
    fn arbitrary_results_map_to_bounded_output(v in arb_json()) {
        if let Ok(result) = serde_json::from_value::<CallToolResult>(v.clone()) {
            let out = to_output(&result, 512);
            prop_assert!(out.text.len() <= 512 + 32);
        }
        let _ = McpContent::parse(&v);
        let _ = serde_json::from_value::<InitializeResult>(v.clone());
        let _ = serde_json::from_value::<McpToolInfo>(v);
    }

    #[test]
    fn names_are_always_valid_and_distinct(tools in prop::collection::vec(".{0,80}", 1..12)) {
        let refs: Vec<&str> = tools.iter().map(String::as_str).collect();
        let mut dedup = refs.clone();
        dedup.sort_unstable();
        dedup.dedup();
        let named = assign_names("srv", &dedup);
        let mut names: Vec<&str> = named.iter().map(|(_, n)| n.as_str()).collect();
        for n in &names {
            prop_assert!(n.len() <= 64 && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'), "{n}");
        }
        names.sort_unstable();
        names.dedup();
        prop_assert_eq!(names.len(), dedup.len());
    }
}
