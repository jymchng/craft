#![allow(clippy::unwrap_used, clippy::expect_used)] // test helpers outside #[test] fns
//! Historical event fixtures: every event type, as written at schema v1, must
//! keep decoding into its typed payload (PRD 04 §4.4).
//!
//! * `fixtures/historical/` -- the original 50 types in the **frozen** shape
//!   written before PRD 04 (no `occurred_at`/`recorded_at`/trace fields).
//!   Never regenerate these once committed; add new files for new shapes.
//! * `fixtures/v1_prd04/` -- the PRD 04 additions at schema v1.
//! * `fixtures/v1_background/` -- the background-work (WP5) additions at
//!   schema v1.
//!
//! When an event type moves to schema v2, keep its v1 file here, register an
//! upcaster, and this test keeps proving old history still decodes.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use craft_domain::events::{Event, EventPayload, EventType, UpcasterRegistry};

fn dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn load(dir: &Path) -> Vec<(String, serde_json::Value)> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "json") {
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            let v = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            out.push((name, v));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn all_fixtures() -> Vec<(String, serde_json::Value)> {
    let mut v = load(&dir("historical"));
    v.extend(load(&dir("v1_prd04")));
    v.extend(load(&dir("v1_background")));
    v
}

#[test]
fn every_event_type_has_a_v1_fixture() {
    let have: BTreeSet<String> = all_fixtures().into_iter().map(|(n, _)| n).collect();
    let want: BTreeSet<String> = EventType::ALL
        .iter()
        .map(|t| t.as_str().to_owned())
        .collect();
    assert_eq!(have, want, "fixture set must match the catalog exactly");
    assert_eq!(load(&dir("historical")).len(), 50);
    // The 35 PRD 04 types plus the craft additions kept with them
    // (`session.permission_mode.changed`, the 3 rewind types, the 4
    // messaging types of WP11 and the 7 memory types of WP12).
    assert_eq!(load(&dir("v1_prd04")).len(), 35 + 4 + 4 + 7);
    assert_eq!(load(&dir("v1_background")).len(), 4);
}

#[test]
fn every_v1_fixture_decodes_into_its_typed_payload() {
    for (name, v) in all_fixtures() {
        assert_eq!(v["schema_version"], 1, "{name}");
        let ev: Event = serde_json::from_value(v.clone())
            .unwrap_or_else(|e| panic!("fixture {name} no longer decodes: {e}"));
        assert!(!ev.is_opaque(), "{name} decoded as opaque");
        assert_eq!(ev.event_type().as_str(), name);
        // Unknown-field tolerance: re-serializing and decoding again is stable.
        let again: Event = serde_json::from_value(serde_json::to_value(&ev).unwrap()).unwrap();
        assert_eq!(again, ev, "{name}");
        // The payload survives byte-for-byte semantically.
        assert_eq!(
            serde_json::to_value(&ev).unwrap()["payload"],
            v["payload"],
            "{name}"
        );
    }
}

#[test]
fn historical_fixtures_predate_the_new_envelope_fields() {
    for (name, v) in load(&dir("historical")) {
        for k in ["occurred_at", "recorded_at", "execution_id", "trace_id"] {
            assert!(v.get(k).is_none(), "{name} must stay in its frozen shape");
        }
        assert!(v.get("timestamp").is_some(), "{name}");
        let ev: Event = serde_json::from_value(v).unwrap();
        // Back-compat rule: recorded_at defaults to the timestamp.
        assert_eq!(ev.recorded_at(), ev.occurred_at(), "{name}");
    }
}

#[test]
fn explicit_registry_decodes_current_versions_identically() {
    let reg = UpcasterRegistry::builtin();
    for (name, v) in all_fixtures() {
        let t: EventType = name.parse().unwrap();
        let p = EventPayload::decode_with(&reg, t, 1, v["payload"].clone()).unwrap();
        assert_eq!(p.event_type(), Some(t));
    }
}
