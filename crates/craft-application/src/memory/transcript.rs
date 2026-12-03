//! Transcript read model for [`MemoryStore`].

use async_trait::async_trait;
use craft_domain::entities::{Item, PartialStreamPolicy};
use craft_domain::events::EventPayload;
use craft_domain::ids::{ItemId, SessionId};
use craft_domain::sequence::Sequence;

use super::MemoryStore;
use super::state::State;
use crate::ports::{
    PortError, PortResult, TranscriptAnchor, TranscriptFilter, TranscriptPage, TranscriptStore,
};

/// The item an event is about, for `AroundEvent` anchoring.
fn payload_item_id(p: &EventPayload) -> Option<ItemId> {
    match p {
        EventPayload::ItemCreated(x) => Some(x.item_id),
        EventPayload::ItemStarted(x) => Some(x.item_id),
        EventPayload::ItemUpdated(x) => Some(x.item_id),
        EventPayload::ItemCompleted(x) => Some(x.item_id),
        EventPayload::ItemFailed(x) => Some(x.item_id),
        EventPayload::ItemCancelled(x) => Some(x.item_id),
        EventPayload::ItemDelta(x) => Some(x.item_id),
        EventPayload::MessageCreated(x) => Some(x.message_id),
        EventPayload::MessageUpdated(x) => Some(x.message_id),
        EventPayload::MessageFinalized(x) => Some(x.message_id),
        EventPayload::MessageRedacted(x) => Some(x.message_id),
        _ => None,
    }
}

fn item_for_event(st: &State, session: &SessionId, seq: Sequence) -> Option<ItemId> {
    let log = st.logs.get(session)?;
    log.archived
        .iter()
        .chain(log.hot.iter())
        .rev()
        .filter(|e| e.sequence <= seq)
        .find_map(|e| payload_item_id(e.payload()))
}

#[async_trait]
impl TranscriptStore for MemoryStore {
    async fn page(
        &self,
        session: &SessionId,
        anchor: TranscriptAnchor,
        limit: u32,
        filter: &TranscriptFilter,
    ) -> PortResult<TranscriptPage> {
        let st = self.lock();
        st.session(session)?;
        let limit = limit.clamp(1, crate::ports::MAX_PAGE_LIMIT) as usize;
        let mut items: Vec<&Item> = st
            .items
            .values()
            .map(|r| &r.value)
            .filter(|i| i.session_id == *session && filter.matches(i))
            .collect();
        items.sort_by_key(|i| i.ordinal);

        let around = |items: &[&Item], id: ItemId| -> PortResult<(usize, usize)> {
            let idx = items
                .iter()
                .position(|i| i.id == id)
                .ok_or_else(|| PortError::not_found("item", id))?;
            let start = idx.saturating_sub(limit / 2);
            Ok((start, (start + limit).min(items.len())))
        };

        let (start, end) = match anchor {
            TranscriptAnchor::Latest => (items.len().saturating_sub(limit), items.len()),
            TranscriptAnchor::After(o) => {
                let start = items.partition_point(|i| i.ordinal <= o);
                (start, (start + limit).min(items.len()))
            }
            TranscriptAnchor::Before(o) => {
                let end = items.partition_point(|i| i.ordinal < o);
                (end.saturating_sub(limit), end)
            }
            TranscriptAnchor::AroundItem(id) => around(&items, id)?,
            TranscriptAnchor::AroundEvent(seq) => {
                let id = item_for_event(&st, session, seq)
                    .ok_or_else(|| PortError::not_found("item for event", seq))?;
                around(&items, id)?
            }
        };
        Ok(TranscriptPage {
            items: items[start..end].iter().map(|i| (*i).clone()).collect(),
            has_more_before: start > 0,
            has_more_after: end < items.len(),
        })
    }

    async fn count(&self, session: &SessionId) -> PortResult<u64> {
        let st = self.lock();
        let n = st
            .items
            .values()
            .filter(|i| i.value.session_id == *session)
            .count();
        Ok(u64::try_from(n).unwrap_or(u64::MAX))
    }

    fn partial_stream_policy(&self) -> PartialStreamPolicy {
        self.partial_stream_policy
    }
}
