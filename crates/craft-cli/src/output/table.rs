//! A small text table and key/value renderer, plus helpers that build them
//! from protocol results viewed as JSON.
//!
//! Human output is derived from the serialized protocol DTOs (the same JSON
//! `--json` prints), addressed by dotted paths. A field the server adds later
//! therefore never breaks rendering, and a field it omits renders as `-`.

use chrono::{DateTime, Utc};
use serde_json::Value;

use super::time;

const BOLD: &str = "\u{1b}[1m";
const DIM: &str = "\u{1b}[2m";
const RESET: &str = "\u{1b}[0m";

/// Wraps `text` in bold when `color` is on.
#[must_use]
pub fn bold(text: &str, color: bool) -> String {
    if color {
        format!("{BOLD}{text}{RESET}")
    } else {
        text.to_owned()
    }
}

/// Dims `text` when `color` is on.
#[must_use]
pub fn dim(text: &str, color: bool) -> String {
    if color {
        format!("{DIM}{text}{RESET}")
    } else {
        text.to_owned()
    }
}

/// A left-aligned text table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Table {
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl Table {
    /// A table with the given column headers.
    #[must_use]
    pub fn new(headers: &[&str]) -> Self {
        Self {
            headers: headers.iter().map(|h| (*h).to_owned()).collect(),
            rows: Vec::new(),
        }
    }

    /// Appends a row; missing cells are empty, extra cells are dropped.
    pub fn row(&mut self, cells: Vec<String>) {
        let mut cells = cells;
        cells.resize(self.headers.len(), String::new());
        self.rows.push(cells);
    }

    /// Number of data rows.
    #[must_use]
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// True when there are no data rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Renders the table. Control characters in cells are replaced so that
    /// server-supplied text cannot inject terminal escape sequences.
    #[must_use]
    pub fn render(&self, color: bool) -> String {
        let clean: Vec<Vec<String>> = self
            .rows
            .iter()
            .map(|row| row.iter().map(|c| sanitize(c)).collect())
            .collect();
        let mut widths: Vec<usize> = self.headers.iter().map(|h| h.chars().count()).collect();
        for row in &clean {
            for (i, cell) in row.iter().enumerate() {
                widths[i] = widths[i].max(cell.chars().count());
            }
        }
        let mut out = String::new();
        let line = |cells: &[String], out: &mut String, header: bool| {
            let mut text = String::new();
            for (i, cell) in cells.iter().enumerate() {
                if i + 1 == cells.len() {
                    text.push_str(cell);
                } else {
                    let pad = widths[i].saturating_sub(cell.chars().count()) + 2;
                    text.push_str(cell);
                    text.push_str(&" ".repeat(pad));
                }
            }
            let text = text.trim_end();
            if header {
                out.push_str(&bold(text, color));
            } else {
                out.push_str(text);
            }
            out.push('\n');
        };
        line(&self.headers, &mut out, true);
        for row in &clean {
            line(row, &mut out, false);
        }
        out
    }
}

/// Replaces control characters (including ESC) by spaces and trims the result.
#[must_use]
pub fn sanitize(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Shortens `text` to `max` characters, ending in `...` when cut.
#[must_use]
pub fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(3)).collect();
    out.push_str("...");
    out
}

/// Renders aligned `key: value` lines; pairs with an empty value are skipped.
#[must_use]
pub fn key_values(pairs: &[(String, String)], color: bool) -> String {
    let shown: Vec<&(String, String)> = pairs.iter().filter(|(_, v)| !v.is_empty()).collect();
    let width = shown
        .iter()
        .map(|(k, _)| k.chars().count())
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    for (key, value) in shown {
        let pad = " ".repeat(width.saturating_sub(key.chars().count()));
        out.push_str(&format!(
            "{}{pad}  {}\n",
            dim(&format!("{key}:"), color),
            sanitize(value)
        ));
    }
    out
}

/// How a [`Col`] renders its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellKind {
    /// Scalars as text; arrays joined with `,`; objects as compact JSON.
    Text,
    /// An RFC 3339 timestamp shown relative to now.
    Time,
    /// The length of an array.
    Count,
    /// Text cut to the given number of characters.
    Short(usize),
}

/// One column (or detail line): a header and the dotted path of its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Col {
    /// Header or key.
    pub header: &'static str,
    /// Dotted path into the row object, e.g. `configuration.model`.
    pub path: &'static str,
    /// Rendering.
    pub kind: CellKind,
}

/// A text column.
#[must_use]
pub const fn col(header: &'static str, path: &'static str) -> Col {
    Col {
        header,
        path,
        kind: CellKind::Text,
    }
}

/// A relative-time column.
#[must_use]
pub const fn time_col(header: &'static str, path: &'static str) -> Col {
    Col {
        header,
        path,
        kind: CellKind::Time,
    }
}

/// A column of text cut to `max` characters.
#[must_use]
pub const fn short_col(header: &'static str, path: &'static str, max: usize) -> Col {
    Col {
        header,
        path,
        kind: CellKind::Short(max),
    }
}

/// An array-length column.
#[must_use]
pub const fn count_col(header: &'static str, path: &'static str) -> Col {
    Col {
        header,
        path,
        kind: CellKind::Count,
    }
}

/// Looks up a dotted path; `None` for a missing member or JSON `null`.
#[must_use]
pub fn lookup<'v>(value: &'v Value, path: &str) -> Option<&'v Value> {
    let mut current = value;
    for part in path.split('.').filter(|p| !p.is_empty()) {
        current = current.get(part)?;
    }
    if current.is_null() {
        None
    } else {
        Some(current)
    }
}

/// Plain text of a JSON value (no quotes around strings).
#[must_use]
pub fn text_of(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(items) => items.iter().map(text_of).collect::<Vec<_>>().join(","),
        Value::Object(_) => value.to_string(),
    }
}

/// The text of `col` in `row`, or an empty string when absent.
#[must_use]
pub fn cell(row: &Value, col: &Col, now: DateTime<Utc>) -> String {
    let Some(value) = lookup(row, col.path) else {
        return String::new();
    };
    match col.kind {
        CellKind::Text => text_of(value),
        CellKind::Time => time::relative_str(&text_of(value), now),
        CellKind::Count => value
            .as_array()
            .map_or_else(|| text_of(value), |a| a.len().to_string()),
        CellKind::Short(max) => truncate(&sanitize(&text_of(value)), max),
    }
}

/// Builds a table with one row per element of the array `items`; absent
/// cells show `-`.
#[must_use]
pub fn table_of(items: &Value, cols: &[Col], now: DateTime<Utc>) -> Table {
    let headers: Vec<&str> = cols.iter().map(|c| c.header).collect();
    let mut table = Table::new(&headers);
    for row in items.as_array().map(Vec::as_slice).unwrap_or_default() {
        table.row(
            cols.iter()
                .map(|c| {
                    let text = cell(row, c, now);
                    if text.is_empty() {
                        "-".to_owned()
                    } else {
                        text
                    }
                })
                .collect(),
        );
    }
    table
}

/// Renders a table, or `empty` when it has no rows.
#[must_use]
pub fn table_or(
    items: &Value,
    cols: &[Col],
    now: DateTime<Utc>,
    color: bool,
    empty: &str,
) -> String {
    let table = table_of(items, cols, now);
    if table.is_empty() {
        format!("{empty}\n")
    } else {
        table.render(color)
    }
}

/// Renders the listed fields of `object` as `key: value` lines, skipping
/// absent ones.
#[must_use]
pub fn details(object: &Value, cols: &[Col], now: DateTime<Utc>, color: bool) -> String {
    let pairs: Vec<(String, String)> = cols
        .iter()
        .map(|c| (c.header.to_owned(), cell(object, c, now)))
        .collect();
    key_values(&pairs, color)
}

/// Renders every member of `object` as `key: value` lines (nested objects are
/// flattened with dotted keys, timestamps are left as RFC 3339).
#[must_use]
pub fn all_details(object: &Value, color: bool) -> String {
    let mut pairs = Vec::new();
    flatten("", object, &mut pairs);
    key_values(&pairs, color)
}

fn flatten(prefix: &str, value: &Value, out: &mut Vec<(String, String)>) {
    match value {
        Value::Object(map) => {
            for (key, member) in map {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten(&path, member, out);
            }
        }
        Value::Null => {}
        other => out.push((prefix.to_owned(), truncate(&text_of(other), 200))),
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use serde_json::json;

    use super::*;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 1, 10, 0, 0)
            .single()
            .unwrap_or_default()
    }

    #[test]
    fn table_aligns_columns_and_trims_trailing_space() {
        let mut t = Table::new(&["ID", "STATUS", "TITLE"]);
        t.row(vec!["ses_1".into(), "running".into(), "Fix".into()]);
        t.row(vec!["ses_22".into(), "ok".into()]);
        assert_eq!(
            t.render(false),
            "ID      STATUS   TITLE\nses_1   running  Fix\nses_22  ok\n"
        );
        assert!(t.render(true).starts_with(BOLD));
    }

    #[test]
    fn control_characters_cannot_reach_the_terminal() {
        let mut t = Table::new(&["TITLE"]);
        t.row(vec!["evil\u{1b}[2Jtitle\nnext".into()]);
        let out = t.render(false);
        assert!(!out.contains('\u{1b}'));
        assert_eq!(out.lines().count(), 2);
    }

    #[test]
    fn table_of_reads_paths_and_formats_time() {
        let items = json!([
            {"id": "ses_1", "status": "running", "configuration": {"model": "m1"},
             "tags": ["a", "b"], "updated_at": "2026-12-01T09:55:00Z"},
            {"id": "ses_2", "status": "completed", "updated_at": "2026-12-01T07:00:00Z"}
        ]);
        let cols = [
            col("ID", "id"),
            col("MODEL", "configuration.model"),
            col("TAGS", "tags"),
            count_col("NTAGS", "tags"),
            time_col("UPDATED", "updated_at"),
        ];
        let out = table_of(&items, &cols, now()).render(false);
        assert_eq!(
            out,
            "ID     MODEL  TAGS  NTAGS  UPDATED\nses_1  m1     a,b   2      5m ago\nses_2  -      -     -      3h ago\n"
        );
        assert_eq!(table_or(&json!([]), &cols, now(), false, "none"), "none\n");
    }

    #[test]
    fn details_skip_absent_fields() {
        let v = json!({"id": "x", "title": null, "nested": {"a": 1}});
        let out = details(&v, &[col("id", "id"), col("title", "title")], now(), false);
        assert_eq!(out, "id:  x\n");
        assert_eq!(all_details(&v, false), "id:        x\nnested.a:  1\n");
    }

    #[test]
    fn truncate_marks_cut_text() {
        assert_eq!(truncate("abcdef", 5), "ab...");
        assert_eq!(truncate("abc", 5), "abc");
    }
}
