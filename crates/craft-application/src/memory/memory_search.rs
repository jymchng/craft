//! In-memory [`MemorySearch`] on [`MemoryStore`]: the same contract as the
//! SQLite FTS5 index (migration 0021), ranked by
//! [`craft_memory::search::score_terms`] (name, description and body weighted
//! 5 : 3 : 1). It lists through the repository port, so it never touches the
//! memory state directly.

use async_trait::async_trait;
use craft_memory::search::{clean_terms, score_terms};

use super::MemoryStore;
use crate::ports::{
    MemoryQuery, MemoryRepository, MemorySearch, MemorySearchHit, MemorySearchQuery,
    MemoryStatusFilter, PageRequest, PortResult, clamp_search_limit, sort_hits,
};

#[async_trait]
impl MemorySearch for MemoryStore {
    async fn search(&self, query: &MemorySearchQuery) -> PortResult<Vec<MemorySearchHit>> {
        let terms = clean_terms(&query.terms);
        if terms.is_empty() || query.scopes.is_empty() {
            return Ok(Vec::new());
        }
        let filter = MemoryQuery {
            scopes: query.scopes.clone(),
            types: query.types.clone(),
            status: MemoryStatusFilter::Active,
        };
        let mut hits = Vec::new();
        let mut page = PageRequest::first(500);
        loop {
            let p = self.list(&filter, &page).await?;
            for entry in p.items {
                let c = &entry.content;
                let score = score_terms(&terms, c.name.as_str(), &c.description, &c.body);
                if score > 0.0 {
                    hits.push(MemorySearchHit { entry, score });
                }
            }
            match p.next_cursor {
                Some(cursor) => page = PageRequest::after(cursor, 500),
                None => break,
            }
        }
        sort_hits(&mut hits);
        hits.truncate(clamp_search_limit(query.limit) as usize);
        Ok(hits)
    }
}
