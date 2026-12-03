//! Benchmarks of the two hot paths of the TUI (PRD 06 §17, PRD 07 §14):
//! rendering a long conversation and taking in a fast event stream.
//!
//! Run with `cargo bench -p craft-tui`. The measured numbers are recorded in
//! `docs/tui/design.md`; there are no pass/fail thresholds here.
#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

use std::hint::black_box;
use std::time::Duration;

use chrono::{DateTime, Utc};
use craft_protocol::events::EventEnvelope;
use craft_tui::app::Registries;
use craft_tui::components::transcript::RenderCache;
use craft_tui::dispatch::handle_event;
use craft_tui::events::{AppEvent, StreamEvent, TuiEvent};
use craft_tui::navigation::RouteId;
use craft_tui::state::{AppState, Caps, ClientState, SessionView, StreamLink, SubscriptionState};
use craft_tui::testing::{key, render_to_string};
use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use crossterm::event::KeyCode;
use serde_json::{Value, json};

const TS: &str = "2026-12-01T10:00:00Z";
const SES: &str = "ses_bench";

fn item(n: u64) -> Value {
    let (kind, payload) = match n % 5 {
        0 => (
            "user_message",
            json!({"text": format!("Question number {n}: why does the parser fail on nested blocks?")}),
        ),
        1 => (
            "assistant_message",
            json!({"text": format!(
                "## Answer {n}\n\nThe parser keeps a **stack** of open blocks and `pop`s too early.\n\n- check the stack depth\n- add a test\n\n```rust\nfn depth(stack: &[Block]) -> usize {{\n    stack.len()\n}}\n```\n"
            )}),
        ),
        2 => (
            "tool_call",
            json!({"tool_call_id": format!("c{n}"), "tool_name": "bash",
                   "arguments": {"command": "cargo test parser"}}),
        ),
        3 => (
            "tool_result",
            json!({"tool_call_id": format!("c{}", n - 1),
                   "output": (0..12).map(|l| format!("test parser::case_{l} ... ok")).collect::<Vec<_>>().join("\n")}),
        ),
        _ => (
            "file_change",
            json!({"path": format!("src/parser/block_{n}.rs"), "change": "modified",
                   "additions": 2, "deletions": 1,
                   "diff": "@@ -10,4 +10,5 @@\n fn close(&mut self) {\n-    self.stack.pop();\n+    let block = self.stack.pop();\n+    self.finish(block);\n }\n"}),
        ),
    };
    json!({
        "id": format!("itm_{n}"), "session_id": SES, "kind": kind, "status": "completed",
        "sequence": n, "created_at": TS, "payload": payload,
    })
}

fn state(items: u64) -> AppState {
    let now: DateTime<Utc> = TS.parse().unwrap();
    let snapshot = serde_json::from_value(json!({
        "session": {
            "id": SES, "owner_id": "usr_owner", "title": "Benchmark", "status": "running",
            "execution_mode": "foreground", "created_at": TS, "updated_at": TS,
            "last_event_sequence": 0
        },
        "last_event_sequence": 0,
        "generated_at": TS,
        "items": (1..=items).map(item).collect::<Vec<_>>(),
    }))
    .unwrap();
    let mut state = AppState::new(
        ClientState::new(Caps::all(), "bench"),
        RouteId::from("conversation"),
        now,
    );
    state.app.open = Some(SessionView::from_snapshot(snapshot));
    state.client.subscription = Some(SubscriptionState {
        session_id: SES.parse().unwrap(),
        link: StreamLink::Live,
        resyncs: 0,
        reconnects: 0,
        refreshes: 0,
        refresh_again: false,
        attachment: None,
    });
    state.ui.terminal.size = (120, 40);
    state
}

fn event(sequence: u64, event_type: &str, payload: Value) -> TuiEvent {
    let envelope: EventEnvelope = serde_json::from_value(json!({
        "event_id": format!("evt_{sequence}"), "event_type": event_type, "sequence": sequence,
        "session_id": SES, "timestamp": TS, "correlation_id": "cor-bench", "payload": payload
    }))
    .unwrap();
    TuiEvent::Application(AppEvent::Session {
        session_id: SES.parse().unwrap(),
        event: StreamEvent::Event(Box::new(envelope)),
    })
}

/// The events of one streaming assistant message: created, `deltas` deltas.
fn stream(first_sequence: u64, deltas: u64) -> Vec<TuiEvent> {
    let mut events = vec![event(
        first_sequence,
        "item.created",
        json!({"item": {
            "id": "itm_stream", "session_id": SES, "kind": "assistant_message",
            "status": "in_progress", "sequence": 1_000_000, "created_at": TS,
            "payload": {"text": ""}
        }}),
    )];
    let mut offset = 0u64;
    for n in 0..deltas {
        let delta = if n % 40 == 39 {
            "\n\n".to_owned()
        } else {
            format!("word{n} ")
        };
        events.push(event(
            first_sequence + 1 + n,
            "item.delta",
            json!({"item_id": "itm_stream", "field": "text", "offset": offset, "delta": delta}),
        ));
        offset += delta.len() as u64;
    }
    events
}

fn render(c: &mut Criterion) {
    let registries = Registries::builtin();
    let mut group = c.benchmark_group("conversation_5000_items");
    group
        .sample_size(10)
        .measurement_time(Duration::from_secs(10));
    // 5 000 items are fed; the projection keeps the newest 2 000
    // (`state::session::MAX_ITEMS`), which is what gets laid out.
    let base = state(5_000);

    // First frame: every block is laid out (Markdown, diffs, tool output).
    group.bench_function("first_frame_cold_cache", |b| {
        b.iter_batched(
            || {
                let mut state = base.clone();
                state.ui.render = RenderCache::default();
                state
            },
            |state| black_box(render_to_string(&state, &registries, 120, 40)),
            BatchSize::LargeInput,
        );
    });

    // Every later frame: nothing changed, the layout is reused.
    let mut warm = base.clone();
    warm.ui.render = RenderCache::default();
    let _ = render_to_string(&warm, &registries, 120, 40);
    group.bench_function("frame_unchanged", |b| {
        b.iter(|| black_box(render_to_string(&warm, &registries, 120, 40)));
    });

    // A key press in the composer and the frame after it.
    let mut typing = base.clone();
    typing.ui.render = RenderCache::default();
    let _ = render_to_string(&typing, &registries, 120, 40);
    group.bench_function("key_press_and_frame", |b| {
        b.iter(|| {
            handle_event(&mut typing, &registries, key(KeyCode::Char('x')));
            black_box(render_to_string(&typing, &registries, 120, 40))
        });
    });

    // One streamed delta and the frame after it: one block is laid out again.
    let mut streaming = base.clone();
    streaming.ui.render = RenderCache::default();
    let mut pending = stream(1, 4_000).into_iter();
    handle_event(&mut streaming, &registries, pending.next().unwrap());
    let _ = render_to_string(&streaming, &registries, 120, 40);
    group.bench_function("stream_delta_and_frame", |b| {
        b.iter(|| {
            if let Some(event) = pending.next() {
                handle_event(&mut streaming, &registries, event);
            }
            black_box(render_to_string(&streaming, &registries, 120, 40))
        });
    });

    // One animation tick while a turn runs, and the frame after it.
    let mut animated = base.clone();
    animated.ui.render = RenderCache::default();
    handle_event(
        &mut animated,
        &registries,
        event(
            1,
            "turn.started",
            json!({"turn": {"id": "trn_bench", "session_id": SES, "sequence": 1,
                           "status": "running", "created_at": TS, "started_at": TS}}),
        ),
    );
    let _ = render_to_string(&animated, &registries, 120, 40);
    group.bench_function("animation_tick_and_frame", |b| {
        b.iter(|| {
            handle_event(
                &mut animated,
                &registries,
                TuiEvent::Frame(Duration::from_millis(80)),
            );
            black_box(render_to_string(&animated, &registries, 120, 40))
        });
    });

    // Scrolling one page up and drawing.
    let mut scrolling = base.clone();
    scrolling.ui.render = RenderCache::default();
    let _ = render_to_string(&scrolling, &registries, 120, 40);
    group.bench_function("page_up_and_frame", |b| {
        b.iter(|| {
            handle_event(&mut scrolling, &registries, key(KeyCode::PageUp));
            black_box(render_to_string(&scrolling, &registries, 120, 40))
        });
    });
    group.finish();
}

fn intake(c: &mut Criterion) {
    let registries = Registries::builtin();
    let mut group = c.benchmark_group("intake_10000_events");
    group
        .sample_size(10)
        .measurement_time(Duration::from_secs(10));
    let base = state(200);
    let events = stream(1, 9_999);

    // Reducing 10 000 events into the projection, no rendering.
    group.bench_function("reduce_only", |b| {
        b.iter_batched(
            || (base.clone(), events.clone()),
            |(mut state, events)| {
                for event in events {
                    handle_event(&mut state, &registries, event);
                }
                black_box(state.client.stats.session_events)
            },
            BatchSize::LargeInput,
        );
    });

    // The same stream as the loop sees it at 10 000 events per second: one
    // frame per 33 ms paint window, that is every 330 events.
    group.bench_function("reduce_with_frames_at_30_fps", |b| {
        b.iter_batched(
            || {
                let mut state = base.clone();
                state.ui.render = RenderCache::default();
                (state, events.clone())
            },
            |(mut state, events)| {
                for (n, event) in events.into_iter().enumerate() {
                    handle_event(&mut state, &registries, event);
                    if n % 330 == 329 {
                        black_box(render_to_string(&state, &registries, 120, 40));
                    }
                }
                black_box(state.client.stats.session_events)
            },
            BatchSize::LargeInput,
        );
    });
    group.finish();
}

criterion_group!(benches, render, intake);
criterion_main!(benches);
