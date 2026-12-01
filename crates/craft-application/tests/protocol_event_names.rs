//! The domain event catalog and the wire protocol's event-type constants must
//! describe the same set of event names.
//!
//! * `protocol_names_are_all_known_to_the_domain` always runs: nothing the
//!   protocol advertises may be missing from the domain catalog.
//! * `catalogs_are_identical` is the full two-way check. It is `#[ignore]`d
//!   until the protocol addendum (PRD 04 event names) is merged; at the time
//!   this test was written `craft-protocol` still listed only the original 50
//!   names. Run it with `-- --ignored` to see the current gap.

use std::collections::BTreeSet;

use craft_domain::events::EventType;
use craft_protocol::events::event_types;

fn domain() -> BTreeSet<&'static str> {
    EventType::ALL.iter().map(|t| t.as_str()).collect()
}

fn protocol() -> BTreeSet<&'static str> {
    event_types::ALL.iter().copied().collect()
}

#[test]
fn protocol_names_are_all_known_to_the_domain() {
    let missing: Vec<_> = protocol().difference(&domain()).copied().collect();
    assert!(
        missing.is_empty(),
        "protocol advertises event types the domain does not define: {missing:?}"
    );
}

#[test]
fn the_original_event_names_are_in_both() {
    // The first 50 domain types are the PRD 01 catalog; the protocol has had
    // them since Wave 1.
    let originals: BTreeSet<_> = EventType::ALL.iter().take(50).map(|t| t.as_str()).collect();
    let missing: Vec<_> = originals.difference(&protocol()).copied().collect();
    assert!(
        missing.is_empty(),
        "protocol lacks original names: {missing:?}"
    );
}

#[test]
#[ignore = "enabled once protocol addendum merges"]
fn catalogs_are_identical() {
    let (d, p) = (domain(), protocol());
    let only_domain: Vec<_> = d.difference(&p).copied().collect();
    let only_protocol: Vec<_> = p.difference(&d).copied().collect();
    assert!(
        only_domain.is_empty() && only_protocol.is_empty(),
        "domain-only: {only_domain:?}; protocol-only: {only_protocol:?}"
    );
    assert_eq!(event_types::ALL.len(), EventType::ALL.len());
}
