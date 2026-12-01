//! Guards against drift between the implemented transition tables / event
//! catalog and the architecture documentation.
//!
//! Each Mermaid diagram in `docs/architecture/session-lifecycle.md` is
//! generated from [`StateMachine::mermaid`]; this test fails when the table
//! changes but the doc does not. Run
//! `cargo test -p craft-domain --test docs_in_sync -- --ignored --nocapture print_mermaid`
//! to print fresh diagrams.

use std::fs;
use std::path::PathBuf;

use craft_domain::events::EventType;
use craft_domain::state::{
    ApprovalStatus, DelegationStatus, ItemStatus, ProcessStatus, RecoveryState, RuntimeStatus,
    SessionStatus, StateMachine, ToolExecutionStatus, TurnStatus, WorkerStatus,
};

fn doc(name: &str) -> String {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "..",
        "..",
        "docs",
        "architecture",
        name,
    ]
    .iter()
    .collect();
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

fn fenced<M: StateMachine>() -> String {
    format!("```mermaid\n{}```", M::mermaid())
}

fn assert_doc_has<M: StateMachine>(doc: &str) {
    let block = fenced::<M>();
    assert!(
        doc.contains(&block),
        "session-lifecycle.md is missing or has a stale diagram for `{}`.\nExpected block:\n{block}",
        M::NAME
    );
}

#[test]
fn lifecycle_doc_diagrams_match_transition_tables() {
    let d = doc("session-lifecycle.md");
    assert_doc_has::<SessionStatus>(&d);
    assert_doc_has::<TurnStatus>(&d);
    assert_doc_has::<ItemStatus>(&d);
    assert_doc_has::<RuntimeStatus>(&d);
    assert_doc_has::<RecoveryState>(&d);
    assert_doc_has::<ProcessStatus>(&d);
    assert_doc_has::<ApprovalStatus>(&d);
    assert_doc_has::<DelegationStatus>(&d);
    assert_doc_has::<WorkerStatus>(&d);
    assert_doc_has::<ToolExecutionStatus>(&d);
}

#[test]
fn event_model_doc_lists_every_event_type() {
    let d = doc("event-model.md");
    for t in EventType::ALL {
        assert!(
            d.contains(&format!("`{}`", t.as_str())),
            "event-model.md does not document `{t}`"
        );
    }
}

#[test]
#[ignore = "prints diagrams for pasting into docs"]
fn print_mermaid() {
    fn p<M: StateMachine>() {
        println!("### {}\n\n{}\n", M::NAME, fenced::<M>());
    }
    p::<SessionStatus>();
    p::<TurnStatus>();
    p::<ItemStatus>();
    p::<RuntimeStatus>();
    p::<RecoveryState>();
    p::<ProcessStatus>();
    p::<ApprovalStatus>();
    p::<DelegationStatus>();
    p::<WorkerStatus>();
    p::<ToolExecutionStatus>();
}
