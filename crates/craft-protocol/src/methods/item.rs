//! `item.*` methods.

use serde::{Deserialize, Serialize};

use crate::dto::{Item, ItemKind};
use crate::ids::{ItemId, SessionId, TurnId};
use crate::pagination::{PageInfo, PageRequest};

/// Params of `item.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemGetParams {
    /// Item.
    pub item_id: ItemId,
}

/// Result of `item.get`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemResult {
    /// The item.
    pub item: Item,
}

/// Params of `item.list`: items of a session ordered by `sequence` ascending.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemListParams {
    /// Session.
    pub session_id: SessionId,
    /// Restrict to a turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// Restrict to these kinds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<ItemKind>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageRequest,
}

/// Result of `item.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemListResult {
    /// Items.
    pub items: Vec<Item>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}
