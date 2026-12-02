//! Shared helpers for the `services_events_*` integration tests.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use chrono::Duration;
use craft_application::ports::AppendOptions;
use craft_application::services::hub::{Subscription, SubscriptionFrame};
use craft_application::services::testing::Harness;
use craft_application::services::{ServiceLimits, SubscriptionLimits};
use craft_domain::entities::ApprovalRule;
use craft_domain::entities::{PermissionCategory, RiskLevel};
use craft_domain::events::payloads::{
    EmptyPayload, ItemDeltaPayload, PermissionRequestedPayload, RuntimeHeartbeatPayload,
};
use craft_domain::events::{Event, EventPayload, NewEvent};
use craft_domain::ids::{ApprovalId, ItemId, SessionId, WorkerId};
use craft_domain::names::AgentId;
use craft_domain::sequence::Sequence;
use futures::FutureExt;

pub fn seq(n: u64) -> Sequence {
    Sequence::new(n).unwrap()
}

pub fn limits(buffer: usize, eph: usize) -> ServiceLimits {
    ServiceLimits {
        subscription: SubscriptionLimits {
            buffer,
            ephemeral_buffer: eph,
            replay_page: 3,
            ..SubscriptionLimits::default()
        },
        ..ServiceLimits::default()
    }
}

pub fn turn_queued(h: &Harness, sid: SessionId) -> NewEvent {
    h.ctx
        .event(
            &h.ctx.system_command("test"),
            sid,
            EventPayload::TurnQueued(EmptyPayload {}),
        )
        .unwrap()
}

pub fn delta(h: &Harness, sid: SessionId, item: ItemId, idx: u64) -> NewEvent {
    h.ctx
        .event(
            &h.ctx.system_command("test"),
            sid,
            EventPayload::ItemDelta(ItemDeltaPayload {
                item_id: item,
                delta_index: idx,
                text: format!("d{idx}"),
            }),
        )
        .unwrap()
}

pub fn permission_requested(h: &Harness, sid: SessionId) -> NewEvent {
    h.ctx
        .event(
            &h.ctx.system_command("test"),
            sid,
            EventPayload::PermissionRequested(PermissionRequestedPayload {
                approval_id: ApprovalId::new(),
                tool_execution_id: None,
                requesting_agent: AgentId::new("coder").unwrap(),
                action_description: "write file".to_owned(),
                risk_level: RiskLevel::Medium,
                requested_permissions: vec![PermissionCategory::FilesystemWrite],
                request_payload_summary: String::new(),
                rule: ApprovalRule::AnyApprover,
                expires_at: h.ctx.now() + Duration::hours(1),
                approval: None,
            }),
        )
        .unwrap()
}

pub fn heartbeat(h: &Harness, sid: SessionId) -> NewEvent {
    h.ctx
        .event(
            &h.ctx.system_command("test"),
            sid,
            EventPayload::RuntimeHeartbeat(RuntimeHeartbeatPayload {
                worker_id: WorkerId::new(),
                resource_usage: None,
                current_operation: None,
            }),
        )
        .unwrap()
}

/// Append `n` `turn.queued` events to the store; returns the persisted events.
pub async fn append(h: &Harness, sid: SessionId, n: usize) -> Vec<Event> {
    let evs = (0..n).map(|_| turn_queued(h, sid)).collect();
    h.ctx
        .ports
        .events
        .append(&sid, evs, AppendOptions::default())
        .await
        .unwrap()
}

/// Everything the subscription can yield right now, without waiting.
pub fn drain(sub: &mut Subscription) -> Vec<SubscriptionFrame> {
    let mut out = Vec::new();
    while let Some(Some(f)) = sub.next().now_or_never() {
        out.push(f);
    }
    out
}

/// Sequences of the `Event` frames.
pub fn seqs(frames: &[SubscriptionFrame]) -> Vec<u64> {
    frames
        .iter()
        .filter_map(|f| match f {
            SubscriptionFrame::Event(e) => Some(e.sequence.get()),
            _ => None,
        })
        .collect()
}

/// Deterministic xorshift64* generator.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n.max(1)
    }
}

/// A shared randomness source: either seeded or a fixed choice list (proptest).
#[derive(Debug, Clone)]
pub struct Choices(Arc<Mutex<ChoicesInner>>);

#[derive(Debug)]
enum ChoicesInner {
    Seeded(Rng),
    List(Vec<u8>, usize),
}

impl Choices {
    pub fn seeded(seed: u64) -> Self {
        Self(Arc::new(Mutex::new(ChoicesInner::Seeded(Rng::new(seed)))))
    }

    pub fn list(v: Vec<u8>) -> Self {
        Self(Arc::new(Mutex::new(ChoicesInner::List(v, 0))))
    }

    pub fn below(&self, n: u64) -> u64 {
        let mut g = self.0.lock().unwrap();
        match &mut *g {
            ChoicesInner::Seeded(r) => r.below(n),
            ChoicesInner::List(v, i) => {
                if v.is_empty() {
                    return 0;
                }
                let x = u64::from(v[*i % v.len()]);
                *i += 1;
                x % n.max(1)
            }
        }
    }
}
