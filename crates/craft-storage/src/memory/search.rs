//! [`MemorySearch`] on SQLite: the FTS5 index of migration 0021.
//!
//! The query is an `OR` of quoted terms over name, description and body,
//! ranked by `bm25` with weights 5 : 3 : 1, then by most recent modification
//! and id (so an answer is a pure function of the stored state). Terms are
//! re-validated here (plain alphanumerics only), so no caller can inject FTS5
//! query syntax.

use async_trait::async_trait;
use craft_application::ports::{
    MemorySearch, MemorySearchHit, MemorySearchQuery, PortResult, clamp_search_limit,
};
use sqlx::{QueryBuilder, Row, Sqlite};

use super::{entry_from_row, push_scopes};
use crate::error::db;
use crate::store::SqliteStore;

/// Most terms in one query (the same bound as `craft_memory::search`).
const MAX_TERMS: usize = 24;
/// Longest term.
const MAX_TERM_CHARS: usize = 48;

/// The terms an FTS5 query may contain: lowercase alphanumerics, unique, in
/// order, bounded.
fn literal_terms(terms: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in terms {
        let t = t.to_lowercase();
        if !t.is_empty()
            && t.chars().count() <= MAX_TERM_CHARS
            && t.chars().all(char::is_alphanumeric)
            && !out.contains(&t)
        {
            out.push(t);
        }
        if out.len() == MAX_TERMS {
            break;
        }
    }
    out
}

/// `"a" OR "b"`: every term is alphanumeric, so quoting is exact.
fn match_expression(terms: &[String]) -> String {
    terms
        .iter()
        .map(|t| format!("\"{t}\""))
        .collect::<Vec<_>>()
        .join(" OR ")
}

#[async_trait]
impl MemorySearch for SqliteStore {
    async fn search(&self, query: &MemorySearchQuery) -> PortResult<Vec<MemorySearchHit>> {
        let terms = literal_terms(&query.terms);
        if terms.is_empty() || query.scopes.is_empty() {
            return Ok(Vec::new());
        }
        let mut qb = QueryBuilder::<Sqlite>::new(
            "SELECT e.doc AS doc, bm25(memory_search, 5.0, 3.0, 1.0) AS rank \
             FROM memory_search JOIN memory_entries e ON e.memory_id = memory_search.memory_id \
             WHERE memory_search MATCH ",
        );
        qb.push_bind(match_expression(&terms));
        qb.push(" AND e.status = 'active'");
        push_scopes(&mut qb, "e.", &query.scopes);
        if !query.types.is_empty() {
            qb.push(" AND e.memory_type IN (");
            let mut sep = qb.separated(", ");
            for t in &query.types {
                sep.push_bind(t.as_str());
            }
            qb.push(")");
        }
        qb.push(" ORDER BY rank ASC, e.modified_at DESC, e.memory_id ASC LIMIT ")
            .push_bind(i64::from(clamp_search_limit(query.limit)));
        let mut c = self.read_conn().await?;
        let rows = qb.build().fetch_all(&mut *c).await.map_err(db)?;
        rows.iter()
            .map(|row| {
                let rank: f64 = row.try_get("rank").map_err(db)?;
                Ok(MemorySearchHit {
                    entry: entry_from_row(row)?,
                    // bm25 is lower-is-better (negative); the port is
                    // higher-is-better.
                    score: -rank,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terms_are_literal_and_bounded() {
        let raw: Vec<String> = ["Alpha", "alpha", "x\"y", "NEAR(", "", "b2"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        assert_eq!(literal_terms(&raw), vec!["alpha", "b2"]);
        assert_eq!(
            match_expression(&["a".into(), "b".into()]),
            "\"a\" OR \"b\""
        );
        let many: Vec<String> = (0..100).map(|i| format!("t{i}")).collect();
        assert_eq!(literal_terms(&many).len(), MAX_TERMS);
    }
}
