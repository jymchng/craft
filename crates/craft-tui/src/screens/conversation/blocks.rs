//! How each kind of conversation entry is drawn.
//!
//! Every function here turns one entry of the structured activity model into
//! wrapped, styled lines. Nothing parses rendered text and nothing infers a
//! state: the state of a tool comes from its item status and the pending
//! approvals, its output from the paired result item or the live output log.
//!
//! Layout convention: column 0 holds the mark of the entry (prompt, dot,
//! status glyph), column 1 is blank, the body starts at column 2. The first
//! span of a tool-like header is the status glyph alone, so that the
//! animation layer can replace it while the work is running.

use chrono::{DateTime, Utc};
use craft_protocol::dto::{
    DelegationStatus, FileChangeKind, ItemPayload, TranscriptEntry, Turn, TurnStatus,
};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;

use crate::commands::keybindings::KeyChord;
use crate::components::markdown::{self, RenderOptions, StreamState};
use crate::components::transcript::{BlockMeta, Pulse};
use crate::components::{ansi, diff, rich};
use crate::state::controls::CompactionMarker;
use crate::state::{ActivityState, ItemView, LogKey, SessionView, TextPhase};
use crate::themes::{Glyphs, Theme};

/// Source lines of output read for an expanded item.
pub const MAX_EXPANDED_LINES: usize = 400;
/// Bytes of output looked at per item, whatever its size.
pub const MAX_OUTPUT_BYTES: usize = 256 * 1024;
/// Diff lines shown for a collapsed file change.
pub const DIFF_PREVIEW_LINES: usize = 12;
/// Rows listed for an expanded group of reads and searches.
pub const MAX_GROUP_ROWS: usize = 100;

/// Everything a block renderer may look at.
#[derive(Debug, Clone, Copy)]
pub struct BlockContext<'a> {
    /// The session.
    pub view: &'a SessionView,
    /// Width of the transcript in cells.
    pub width: usize,
    /// Widest text column for prose.
    pub measure: usize,
    /// Theme tokens.
    pub theme: &'a Theme,
    /// Glyph set.
    pub glyphs: Glyphs,
    /// The terminal shows colour (tool output keeps its colours).
    pub color: bool,
    /// Render assistant text as Markdown.
    pub markdown: bool,
    /// Highlighting service, when highlighting is on.
    pub highlighter: Option<&'a crate::components::highlight::Highlighter>,
    /// Output lines of a collapsed result.
    pub preview: usize,
    /// Detailed view: hidden entries are shown.
    pub detailed: bool,
    /// The key of the detailed view, for `(ctrl+o to expand)` hints.
    pub expand_key: Option<KeyChord>,
}

/// The lines of one block and what the screen needs to know about it.
#[derive(Debug, Default)]
pub struct Rendered {
    /// The lines (without the blank line that separates blocks).
    pub lines: Vec<Line<'static>>,
    /// Facts for the screen.
    pub meta: BlockMeta,
}

impl Rendered {
    fn lines(lines: Vec<Line<'static>>) -> Self {
        Self {
            lines,
            meta: BlockMeta::default(),
        }
    }
}

/// The glyph, style and label of an activity state. Completed work has no
/// label; every other state is also named in words.
#[must_use]
pub fn state_mark(
    state: ActivityState,
    theme: &Theme,
    glyphs: Glyphs,
) -> (&'static str, Style, Option<&'static str>) {
    match state {
        ActivityState::Pending => (glyphs.pending, theme.dim, Some("pending")),
        ActivityState::Running => (glyphs.running, theme.accent, Some("running")),
        ActivityState::Completed => (glyphs.check, theme.ok, None),
        ActivityState::Failed => (glyphs.failed, theme.error, Some("failed")),
        ActivityState::Cancelled => (glyphs.cancelled, theme.warn, Some("cancelled")),
        ActivityState::AwaitingApproval => {
            (glyphs.waiting, theme.warn, Some("waiting for approval"))
        }
    }
}

const fn pulse_of(state: ActivityState) -> Pulse {
    match state {
        ActivityState::Pending => Pulse::Pending,
        ActivityState::Running => Pulse::Running,
        ActivityState::AwaitingApproval => Pulse::Waiting,
        ActivityState::Completed => Pulse::Settled,
        ActivityState::Failed | ActivityState::Cancelled => Pulse::Failed,
    }
}

fn one_line(text: &str) -> String {
    rich::clean(&text.split_whitespace().collect::<Vec<_>>().join(" "), 1)
}

/// Tool arguments on one line: the value alone when there is a single string
/// argument, `key: value` pairs otherwise.
#[must_use]
pub fn compact_args(arguments: &Value) -> String {
    let show = |value: &Value| match value {
        Value::String(text) => one_line(text),
        other => one_line(&other.to_string()),
    };
    match arguments {
        Value::Null => String::new(),
        Value::Object(map) if map.is_empty() => String::new(),
        Value::Object(map) if map.len() == 1 => map.values().next().map(show).unwrap_or_default(),
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| format!("{key}: {}", show(value)))
            .collect::<Vec<_>>()
            .join(", "),
        other => show(other),
    }
}

/// A duration as `0.3s`, `12s` or `1m05s`.
#[must_use]
pub fn duration_label(from: DateTime<Utc>, to: DateTime<Utc>) -> Option<String> {
    let millis = (to - from).num_milliseconds();
    if millis < 0 {
        return None;
    }
    Some(if millis < 10_000 {
        format!("{}.{}s", millis / 1000, (millis % 1000) / 100)
    } else if millis < 60_000 {
        format!("{}s", millis / 1000)
    } else {
        format!("{}m{:02}s", millis / 60_000, (millis % 60_000) / 1000)
    })
}

fn count(n: u64) -> String {
    if n < 1_000 {
        n.to_string()
    } else if n < 1_000_000 {
        format!("{}.{}k", n / 1_000, (n % 1_000) / 100)
    } else {
        format!("{}.{}M", n / 1_000_000, (n % 1_000_000) / 100_000)
    }
}

/// A token count as `356`, `1.2k` or `3.4M`.
#[must_use]
pub fn token_count(n: u64) -> String {
    count(n)
}

/// Token counts as `1.2k in / 356 out`.
#[must_use]
pub fn tokens_label(input: u64, output: u64) -> String {
    format!("{} in / {} out", count(input), count(output))
}

/// A cost in micro-units of `currency` as `$0.0123` or `0.0123 EUR`.
#[must_use]
pub fn cost_label(currency: &str, micros: u64) -> String {
    let whole = micros / 1_000_000;
    let fraction = (micros % 1_000_000) / 100;
    if currency.eq_ignore_ascii_case("usd") {
        format!("${whole}.{fraction:04}")
    } else {
        format!("{whole}.{fraction:04} {}", one_line(currency))
    }
}

impl BlockContext<'_> {
    fn text_width(&self) -> usize {
        self.width.min(self.measure).max(1)
    }

    /// `mark body…` with the rest of the lines indented under the body.
    fn marked(
        &self,
        mark: &str,
        mark_style: Style,
        body: Vec<Vec<Span<'static>>>,
    ) -> Vec<Line<'static>> {
        let first = [
            Span::styled(mark.to_owned(), mark_style),
            Span::raw(" ".repeat(2usize.saturating_sub(rich::width(mark)).max(1))),
        ];
        let rest = [Span::raw("  ")];
        rich::prefixed(body, &first, &rest)
    }

    fn body_width(&self) -> usize {
        self.text_width().saturating_sub(2).max(1)
    }

    /// One header line: glyph, bold name, dim arguments, then the facts
    /// (state label, duration, counts), truncated to the width.
    fn header(
        &self,
        state: ActivityState,
        name: &str,
        arguments: &str,
        facts: Vec<Span<'static>>,
    ) -> Line<'static> {
        let (glyph, style, label) = state_mark(state, self.theme, self.glyphs);
        let mut tail: Vec<Span<'static>> = Vec::new();
        if let Some(label) = label {
            tail.push(Span::styled(format!("  {label}"), style));
        }
        for (index, fact) in facts.into_iter().enumerate() {
            tail.push(Span::raw(if index == 0 { "  " } else { " " }));
            tail.push(fact);
        }
        let lead = rich::width(glyph).max(1) + 1;
        let tail_width = rich::spans_width(&tail);
        let room = self.width.saturating_sub(lead + tail_width);
        let mut title = vec![Span::styled(one_line(name), self.theme.tool)];
        if !arguments.is_empty() {
            title.push(Span::styled(format!("({arguments})"), self.theme.dim));
        }
        let mut spans = vec![Span::styled(glyph.to_owned(), style), Span::raw(" ")];
        spans.extend(rich::truncate(title, room.max(4), self.glyphs.ellipsis));
        spans.extend(tail);
        Line::from(rich::truncate(spans, self.width, self.glyphs.ellipsis))
    }

    /// Lines under a header: the first one behind the result gutter, the
    /// others aligned with it.
    fn result(&self, body: Vec<Line<'static>>) -> Vec<Line<'static>> {
        let gutter = format!("  {} ", self.glyphs.result);
        let blank = " ".repeat(rich::width(&gutter));
        body.into_iter()
            .enumerate()
            .map(|(index, line)| {
                let mut spans = vec![if index == 0 {
                    Span::styled(gutter.clone(), self.theme.gutter)
                } else {
                    Span::raw(blank.clone())
                }];
                spans.extend(line.spans);
                Line::from(spans)
            })
            .collect()
    }

    fn result_width(&self) -> usize {
        self.width
            .saturating_sub(rich::width(self.glyphs.result) + 3)
            .max(1)
    }

    /// `… +N lines (ctrl+o to expand)`, Claude Code's wording, naming the
    /// key that is really bound.
    fn more_lines(&self, hidden: usize) -> String {
        match self.expand_key {
            Some(key) => format!(
                "{} +{hidden} lines ({} to expand)",
                self.glyphs.ellipsis,
                key.hint()
            ),
            None => format!("{} +{hidden} lines", self.glyphs.ellipsis),
        }
    }

    fn note(&self, text: String) -> Line<'static> {
        Line::from(rich::truncate(
            vec![Span::styled(text, self.theme.dim)],
            self.result_width(),
            self.glyphs.ellipsis,
        ))
    }

    /// Output of a tool or command: sanitised, ANSI colours kept, bounded.
    /// Collapsed shows the first `preview` lines (the last ones for a live
    /// tail) and how many more there are.
    fn output(&self, text: &str, style: Style, expanded: bool, tail: bool) -> Vec<Line<'static>> {
        let mut text = text.strip_suffix('\n').unwrap_or(text);
        let mut clipped = false;
        if text.len() > MAX_OUTPUT_BYTES {
            let mut cut = MAX_OUTPUT_BYTES;
            while cut > 0 && !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text = &text[..cut];
            clipped = true;
        }
        if text.trim().is_empty() {
            return Vec::new();
        }
        let total = text.split('\n').count();
        let limit = if expanded {
            MAX_EXPANDED_LINES
        } else {
            self.preview.max(1)
        };
        let shown = total.min(limit);
        let hidden = total - shown;
        let selected: Vec<&str> = if tail && !expanded {
            text.split('\n').skip(hidden).collect()
        } else {
            text.split('\n').take(shown).collect()
        };
        let mut lines = Vec::new();
        if tail && !expanded && hidden > 0 {
            lines.push(self.note(format!("{} {hidden} earlier lines", self.glyphs.ellipsis)));
        }
        lines.extend(ansi::to_lines(
            &selected.join("\n"),
            self.result_width(),
            style,
            self.color,
        ));
        if (expanded || !tail) && hidden > 0 {
            lines.push(self.note(if expanded {
                format!(
                    "{} {hidden} more lines are not shown (the view keeps the first {MAX_EXPANDED_LINES})",
                    self.glyphs.ellipsis
                )
            } else {
                self.more_lines(hidden)
            }));
        }
        if clipped {
            lines.push(self.note(format!(
                "{} output cut at {} KiB",
                self.glyphs.ellipsis,
                MAX_OUTPUT_BYTES / 1024
            )));
        }
        lines
    }

    /// A message of the user: prompt mark and a band behind the text.
    pub fn user(&self, text: &str, author: Option<&str>) -> Rendered {
        let theme = self.theme;
        let band = theme.user_band;
        let width = self.body_width();
        let wrapped: Vec<Vec<Span<'static>>> = markdown::render_plain(text, width, band)
            .into_iter()
            .map(|line| line.spans)
            .collect();
        let widest = wrapped
            .iter()
            .map(|l| rich::spans_width(l))
            .max()
            .unwrap_or(0);
        let mut lines = Vec::with_capacity(wrapped.len() + 1);
        for (index, mut spans) in wrapped.into_iter().enumerate() {
            // The band is as wide as the widest line, so a short message is
            // a compact block and a long one a full band.
            rich::pad(&mut spans, (widest + 1).min(width), band);
            let mut line = vec![if index == 0 {
                Span::styled(format!("{} ", self.glyphs.prompt), theme.prompt)
            } else {
                Span::raw("  ")
            }];
            line.extend(spans);
            lines.push(Line::from(line));
        }
        if let Some(author) = author {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(format!("sent by {}", one_line(author)), theme.dim),
            ]));
        }
        Rendered {
            lines,
            meta: BlockMeta {
                prompt: true,
                ..BlockMeta::default()
            },
        }
    }

    /// Assistant text: a dot and Markdown. While the item is still being
    /// written only the open block is parsed again (`stream`).
    pub fn assistant(&self, item: &ItemView, stream: Option<Box<StreamState>>) -> Rendered {
        let theme = self.theme;
        let text = item.text().unwrap_or_default();
        let streaming = item.in_progress();
        let mut meta = BlockMeta {
            streaming: streaming && item.phase == TextPhase::Streaming,
            ..BlockMeta::default()
        };
        let body: Vec<Line<'static>> = if self.markdown {
            let options = RenderOptions {
                width: self.body_width(),
                theme,
                glyphs: self.glyphs,
                highlighter: self.highlighter,
                base: theme.base,
            };
            let rendered = if streaming {
                let mut state = stream.unwrap_or_default();
                let rendered = markdown::render_streaming(text, options, &mut state);
                meta.stream = Some(state);
                rendered
            } else {
                markdown::render(text, options)
            };
            meta.wants_highlight = rendered.pending_highlight;
            rendered.lines
        } else {
            markdown::render_plain(text, self.body_width(), theme.base)
        };
        if body.is_empty() && !streaming {
            return Rendered {
                lines: Vec::new(),
                meta,
            };
        }
        let mut body: Vec<Vec<Span<'static>>> = body.into_iter().map(|l| l.spans).collect();
        if body.is_empty() {
            body.push(Vec::new());
        }
        let mut lines = self.marked(self.glyphs.dot, theme.assistant, body);
        if self.detailed {
            // Claude Code's detailed transcript stamps each message with its
            // time and model (server time, UTC).
            let model = item
                .item
                .payload
                .get("model")
                .and_then(Value::as_str)
                .map(one_line);
            let mut stamp = item.item.created_at.format("%H:%M:%SZ").to_string();
            if let Some(model) = model.filter(|m| !m.is_empty()) {
                stamp.push_str(self.glyphs.middot);
                stamp.push_str(&model);
            }
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(stamp, theme.dim),
            ]));
        }
        if matches!(item.phase, TextPhase::NeedsRefetch | TextPhase::Capped) {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    "(partial: the complete text arrives when the message is finished)",
                    theme.dim,
                ),
            ]));
        }
        Rendered { lines, meta }
    }

    /// A reasoning summary: one dim line, the text when expanded.
    pub fn reasoning(&self, summary: &str, expanded: bool) -> Rendered {
        let theme = self.theme;
        let style = theme.dim.add_modifier(Modifier::ITALIC);
        let meta = BlockMeta {
            expandable: true,
            expanded,
            ..BlockMeta::default()
        };
        let lines = if expanded {
            let body = markdown::render_plain(summary, self.body_width(), style)
                .into_iter()
                .map(|l| l.spans)
                .collect();
            self.marked(self.glyphs.reasoning, theme.dim, body)
        } else {
            let first = summary.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
            let spans = rich::truncate(
                vec![Span::styled(one_line(first), style)],
                self.body_width(),
                self.glyphs.ellipsis,
            );
            self.marked(self.glyphs.reasoning, theme.dim, vec![spans])
        };
        Rendered { lines, meta }
    }

    /// A tool call with its result (or its live output while it runs).
    pub fn tool(&self, call: &ItemView, result: Option<&ItemView>, expanded: bool) -> Rendered {
        let theme = self.theme;
        let Ok(ItemPayload::ToolCall(payload)) = call.item.typed_payload() else {
            return self.other(call);
        };
        let mut state = self.view.activity(call).state;
        let outcome = result.and_then(|r| match r.item.typed_payload() {
            Ok(ItemPayload::ToolResult(p)) => Some(p),
            _ => None,
        });
        if outcome.as_ref().is_some_and(|o| o.is_error) && state == ActivityState::Completed {
            state = ActivityState::Failed;
        }
        let ended = result
            .and_then(|r| r.item.completed_at)
            .or(call.item.completed_at);
        let mut facts = Vec::new();
        if let Some(label) = ended.and_then(|end| duration_label(call.item.created_at, end)) {
            facts.push(Span::styled(label, theme.dim));
        }
        let mut lines = vec![self.header(
            state,
            &payload.tool_name,
            &compact_args(&payload.arguments),
            facts,
        )];
        let mut body = Vec::new();
        match &outcome {
            Some(outcome) => {
                let style = if outcome.is_error {
                    theme.error
                } else {
                    theme.base
                };
                body.extend(self.output(&outcome.output, style, expanded, false));
                if outcome.truncated {
                    body.push(self.note(
                        "(the server truncated this output; fetching the full output on demand \
                         is not available yet)"
                            .to_owned(),
                    ));
                }
            }
            None => {
                let live = payload
                    .tool_execution_id
                    .as_ref()
                    .and_then(|id| self.view.log(&LogKey::Tool(id.to_string())));
                if let Some(log) = live {
                    let text = log.lines.iter().cloned().collect::<Vec<_>>().join("\n");
                    body.extend(self.output(&text, theme.base, expanded, state.is_active()));
                }
            }
        }
        let expandable = !body.is_empty();
        lines.extend(self.result(body));
        Rendered {
            lines,
            meta: BlockMeta {
                expandable,
                expanded,
                pulse: Some(pulse_of(state)),
                started_at: (state == ActivityState::Running).then_some(call.item.created_at),
                ..BlockMeta::default()
            },
        }
    }

    /// A tool result whose call is not loaded.
    pub fn orphan_result(&self, item: &ItemView, expanded: bool) -> Rendered {
        let theme = self.theme;
        let Ok(ItemPayload::ToolResult(payload)) = item.item.typed_payload() else {
            return self.other(item);
        };
        let state = if payload.is_error {
            ActivityState::Failed
        } else {
            ActivityState::Completed
        };
        let style = if payload.is_error {
            theme.error
        } else {
            theme.base
        };
        let mut lines = vec![self.header(state, "tool result", "", Vec::new())];
        let body = self.output(&payload.output, style, expanded, false);
        let expandable = !body.is_empty();
        lines.extend(self.result(body));
        Rendered {
            lines,
            meta: BlockMeta {
                expandable,
                expanded,
                pulse: Some(Pulse::Settled),
                ..BlockMeta::default()
            },
        }
    }

    /// A shell command with its exit code and output excerpt.
    pub fn command(&self, item: &ItemView, expanded: bool) -> Rendered {
        let theme = self.theme;
        let Ok(ItemPayload::CommandExecution(payload)) = item.item.typed_payload() else {
            return self.other(item);
        };
        let state = self.view.activity(item).state;
        let mut command = payload.command.clone();
        for argument in &payload.arguments {
            command.push(' ');
            command.push_str(argument);
        }
        let mut facts = Vec::new();
        if let Some(code) = payload.exit_code.filter(|code| *code != 0) {
            facts.push(Span::styled(format!("exit {code}"), theme.error));
        }
        if let Some(label) = item
            .item
            .completed_at
            .and_then(|end| duration_label(item.item.created_at, end))
        {
            facts.push(Span::styled(label, theme.dim));
        }
        let mut lines = vec![self.header(state, "$", &one_line(&command), facts)];
        let mut body = Vec::new();
        let live = payload
            .process_id
            .as_ref()
            .and_then(|id| self.view.log(&LogKey::Process(id.to_string())));
        let style = if state == ActivityState::Failed {
            theme.error
        } else {
            theme.base
        };
        match (&payload.output_excerpt, live) {
            (Some(excerpt), _) => body.extend(self.output(excerpt, style, expanded, false)),
            (None, Some(log)) => {
                let text = log.lines.iter().cloned().collect::<Vec<_>>().join("\n");
                body.extend(self.output(&text, style, expanded, state.is_active()));
            }
            (None, None) => {}
        }
        if self.detailed {
            if let Some(directory) = &payload.working_directory {
                body.push(self.note(format!("in {}", one_line(directory))));
            }
            if let Some(process) = &payload.process_id {
                body.push(self.note(format!("process {process}")));
            }
        }
        let expandable = !body.is_empty();
        lines.extend(self.result(body));
        Rendered {
            lines,
            meta: BlockMeta {
                expandable,
                expanded,
                pulse: Some(pulse_of(state)),
                ..BlockMeta::default()
            },
        }
    }

    fn read_row(item: &ItemView) -> Option<String> {
        match item.item.typed_payload() {
            Ok(ItemPayload::FileRead(p)) => Some(match (p.start_line, p.end_line) {
                (Some(start), Some(end)) => format!("{}:{start}-{end}", one_line(&p.path)),
                (Some(start), None) => format!("{}:{start}", one_line(&p.path)),
                _ => one_line(&p.path),
            }),
            Ok(ItemPayload::SearchResult(p)) => Some(format!(
                "search \"{}\": {} hit(s)",
                one_line(&p.query),
                p.hits.len()
            )),
            _ => None,
        }
    }

    /// Reads and searches: one of them is a line, several fold into a
    /// summary that lists them when expanded.
    pub fn lookups(&self, items: &[&ItemView], expanded: bool) -> Rendered {
        let theme = self.theme;
        let state = items
            .iter()
            .map(|item| self.view.activity(item).state)
            .find(|state| *state != ActivityState::Completed)
            .unwrap_or(ActivityState::Completed);
        let rows: Vec<String> = items.iter().filter_map(|i| Self::read_row(i)).collect();
        let (reads, searches) = items.iter().fold((0usize, 0usize), |(r, s), item| {
            if item.item.kind == craft_protocol::dto::ItemKind::FileRead {
                (r + 1, s)
            } else {
                (r, s + 1)
            }
        });
        if let [single] = items {
            let name = if reads == 1 { "Read" } else { "Search" };
            let detail = match single.item.typed_payload() {
                Ok(ItemPayload::SearchResult(p)) => format!("\"{}\"", one_line(&p.query)),
                _ => rows.first().cloned().unwrap_or_default(),
            };
            let mut facts = Vec::new();
            let mut body = Vec::new();
            if let Ok(ItemPayload::SearchResult(p)) = single.item.typed_payload() {
                facts.push(Span::styled(format!("{} hit(s)", p.hits.len()), theme.dim));
                if expanded {
                    for hit in p.hits.iter().take(MAX_GROUP_ROWS) {
                        let mut row = one_line(&hit.location);
                        if let Some(line) = hit.line {
                            row.push_str(&format!(":{line}"));
                        }
                        if let Some(snippet) = &hit.snippet {
                            row.push_str(&format!("  {}", one_line(snippet)));
                        }
                        body.push(self.note(row));
                    }
                }
                let lines = std::iter::once(self.header(state, name, &detail, facts))
                    .chain(self.result(body))
                    .collect();
                return Rendered {
                    lines,
                    meta: BlockMeta {
                        expandable: !p.hits.is_empty(),
                        expanded,
                        pulse: Some(pulse_of(state)),
                        ..BlockMeta::default()
                    },
                };
            }
            return Rendered {
                lines: vec![self.header(state, name, &detail, facts)],
                meta: BlockMeta {
                    pulse: Some(pulse_of(state)),
                    ..BlockMeta::default()
                },
            };
        }
        let mut parts = Vec::new();
        if reads > 0 {
            parts.push(format!(
                "Read {reads} file{}",
                if reads == 1 { "" } else { "s" }
            ));
        }
        if searches > 0 {
            let noun = if searches == 1 { "search" } else { "searches" };
            parts.push(if parts.is_empty() {
                format!("Ran {searches} {noun}")
            } else {
                format!("ran {searches} {noun}")
            });
        }
        let facts = match (expanded, self.expand_key) {
            (false, Some(key)) => vec![Span::styled(
                format!("({} to expand)", key.hint()),
                self.theme.dim,
            )],
            _ => Vec::new(),
        };
        let mut lines = vec![self.header(state, &parts.join(", "), "", facts)];
        if expanded {
            let mut body: Vec<Line<'static>> = rows
                .iter()
                .take(MAX_GROUP_ROWS)
                .map(|row| self.note(row.clone()))
                .collect();
            if rows.len() > MAX_GROUP_ROWS {
                body.push(self.note(format!(
                    "{} +{} more",
                    self.glyphs.ellipsis,
                    rows.len() - MAX_GROUP_ROWS
                )));
            }
            lines.extend(self.result(body));
        }
        Rendered {
            lines,
            meta: BlockMeta {
                expandable: true,
                expanded,
                pulse: Some(pulse_of(state)),
                ..BlockMeta::default()
            },
        }
    }

    /// A file change: `Update(path)  +a −d` and the numbered diff.
    pub fn file_change(&self, item: &ItemView, expanded: bool) -> Rendered {
        let theme = self.theme;
        let Ok(ItemPayload::FileChange(payload)) = item.item.typed_payload() else {
            return self.other(item);
        };
        let state = self.view.activity(item).state;
        let name = match payload.change {
            FileChangeKind::Created => "Create",
            FileChangeKind::Modified => "Update",
            FileChangeKind::Deleted => "Delete",
            FileChangeKind::Renamed => "Rename",
            _ => "Change",
        };
        let path = match &payload.old_path {
            Some(old) if old != &payload.path => {
                format!("{} -> {}", one_line(old), one_line(&payload.path))
            }
            _ => one_line(&payload.path),
        };
        let facts = vec![
            Span::styled(format!("+{}", payload.additions), theme.diff_add),
            Span::styled(
                format!("{}{}", self.glyphs.minus, payload.deletions),
                theme.diff_del,
            ),
        ];
        let mut lines = vec![self.header(state, name, &path, facts)];
        let mut body = Vec::new();
        if let Some(text) = payload.diff.as_deref().filter(|d| !d.trim().is_empty()) {
            let bounded = if text.len() > MAX_OUTPUT_BYTES {
                let mut cut = MAX_OUTPUT_BYTES;
                while cut > 0 && !text.is_char_boundary(cut) {
                    cut -= 1;
                }
                &text[..cut]
            } else {
                text
            };
            // Narrow terminals keep one line of context around a change.
            let context = (self.width < 80).then_some(1);
            let mut rendered =
                diff::render(bounded, self.result_width(), theme, self.glyphs, context);
            let limit = if expanded {
                MAX_EXPANDED_LINES
            } else {
                DIFF_PREVIEW_LINES
            };
            let hidden = rendered.len().saturating_sub(limit);
            rendered.truncate(limit);
            body.extend(rendered);
            if hidden > 0 {
                body.push(self.note(if expanded {
                    format!("{} +{hidden} lines", self.glyphs.ellipsis)
                } else {
                    self.more_lines(hidden)
                }));
            }
        }
        let expandable = body.len() > 1;
        lines.extend(self.result(body));
        Rendered {
            lines,
            meta: BlockMeta {
                expandable,
                expanded,
                pulse: Some(pulse_of(state)),
                ..BlockMeta::default()
            },
        }
    }

    /// Work delegated to a child agent, with its answer when it has one.
    pub fn delegation(
        &self,
        call: &ItemView,
        result: Option<&ItemView>,
        expanded: bool,
    ) -> Rendered {
        let theme = self.theme;
        let Ok(ItemPayload::AgentDelegation(payload)) = call.item.typed_payload() else {
            return self.other(call);
        };
        let known = self
            .view
            .agents
            .iter()
            .rev()
            .find(|agent| agent.id == payload.delegation_id);
        let mut state = match known.map(|agent| agent.status) {
            Some(DelegationStatus::Pending) => ActivityState::Pending,
            Some(DelegationStatus::Running) => ActivityState::Running,
            Some(DelegationStatus::Completed) => ActivityState::Completed,
            Some(DelegationStatus::Failed) => ActivityState::Failed,
            Some(DelegationStatus::Cancelled) => ActivityState::Cancelled,
            _ => self.view.activity(call).state,
        };
        let outcome = result.and_then(|r| match r.item.typed_payload() {
            Ok(ItemPayload::AgentResult(p)) => Some(p),
            _ => None,
        });
        if let Some(outcome) = &outcome {
            state = if outcome.success {
                ActivityState::Completed
            } else {
                ActivityState::Failed
            };
        }
        let child = payload
            .child_session_id
            .clone()
            .or_else(|| outcome.as_ref().and_then(|o| o.child_session_id.clone()))
            .or_else(|| known.and_then(|agent| agent.child_session_id.clone()));
        let mut facts = Vec::new();
        let ended = result.and_then(|r| r.item.completed_at);
        if let Some(label) = ended.and_then(|end| duration_label(call.item.created_at, end)) {
            facts.push(Span::styled(label, theme.dim));
        }
        let mut lines = vec![self.header(state, "agent", &one_line(&payload.task), facts)];
        let mut body = Vec::new();
        if let Some(child) = &child {
            body.push(self.note(format!(
                "child session {child} (focus the item and press Tab to open)"
            )));
        }
        if let Some(outcome) = &outcome {
            let style = if outcome.success {
                theme.base
            } else {
                theme.error
            };
            body.extend(self.output(&outcome.summary, style, expanded, false));
        }
        let expandable = outcome.is_some() || child.is_some();
        lines.extend(self.result(body));
        Rendered {
            lines,
            meta: BlockMeta {
                expandable,
                expanded,
                target: child.map(|id| id.to_string()),
                pulse: Some(pulse_of(state)),
                ..BlockMeta::default()
            },
        }
    }

    /// The answer of a child agent whose delegation is not loaded.
    pub fn orphan_agent_result(&self, item: &ItemView, expanded: bool) -> Rendered {
        let theme = self.theme;
        let Ok(ItemPayload::AgentResult(payload)) = item.item.typed_payload() else {
            return self.other(item);
        };
        let state = if payload.success {
            ActivityState::Completed
        } else {
            ActivityState::Failed
        };
        let style = if payload.success {
            theme.base
        } else {
            theme.error
        };
        let mut lines = vec![self.header(state, "agent result", "", Vec::new())];
        lines.extend(self.result(self.output(&payload.summary, style, expanded, false)));
        Rendered {
            lines,
            meta: BlockMeta {
                expandable: true,
                expanded,
                target: payload.child_session_id.map(|id| id.to_string()),
                pulse: Some(Pulse::Settled),
                ..BlockMeta::default()
            },
        }
    }

    /// An approval request: prominent while it is pending, hidden afterwards
    /// (the detailed view shows it).
    pub fn approval_request(&self, item: &ItemView) -> Rendered {
        let theme = self.theme;
        let Ok(ItemPayload::ApprovalRequest(payload)) = item.item.typed_payload() else {
            return self.other(item);
        };
        let pending = self.view.activity(item).state == ActivityState::AwaitingApproval;
        if !pending && !self.detailed {
            return Rendered::default();
        }
        let (mark, style, text) = if pending {
            (
                self.glyphs.waiting,
                theme.warn,
                format!("Waiting for approval: {}", one_line(&payload.summary)),
            )
        } else {
            (
                self.glyphs.bullet,
                theme.dim,
                format!("approval requested: {}", one_line(&payload.summary)),
            )
        };
        let body = rich::wrap(&[(text, style)], self.body_width());
        Rendered {
            lines: self.marked(mark, style, body),
            meta: BlockMeta {
                pulse: pending.then_some(Pulse::Waiting),
                ..BlockMeta::default()
            },
        }
    }

    /// The decision of an approval: a rejection is always shown, an approval
    /// only in the detailed view.
    pub fn approval_response(&self, item: &ItemView) -> Rendered {
        let theme = self.theme;
        let Ok(ItemPayload::ApprovalResponse(payload)) = item.item.typed_payload() else {
            return self.other(item);
        };
        let who = payload
            .decided_by
            .as_ref()
            .map(|user| format!(" by {user}"))
            .unwrap_or_default();
        let approved = payload.outcome.eq_ignore_ascii_case("approved")
            || payload.outcome.eq_ignore_ascii_case("approve");
        let (mark, style, text) = if approved {
            if !self.detailed {
                return Rendered::default();
            }
            (self.glyphs.check, theme.dim, format!("approved{who}"))
        } else {
            (
                self.glyphs.cancelled,
                theme.warn,
                format!(
                    "Not run{}{}{who}",
                    self.glyphs.middot,
                    one_line(&payload.outcome)
                ),
            )
        };
        let body = rich::wrap(&[(text, style)], self.body_width());
        Rendered::lines(self.marked(mark, style, body))
    }

    /// An execution error.
    pub fn error(&self, kind: &str, message: &str, retryable: bool) -> Rendered {
        let theme = self.theme;
        let mut pieces = vec![(
            format!("Error{}{}", self.glyphs.middot, one_line(kind)),
            theme.error,
        )];
        if retryable {
            pieces.push(("  (retryable)".to_owned(), theme.dim));
        }
        let mut body = rich::wrap(&pieces, self.body_width());
        body.extend(
            markdown::render_plain(
                message,
                self.body_width(),
                theme.error.remove_modifier(Modifier::BOLD),
            )
            .into_iter()
            .map(|l| l.spans),
        );
        Rendered::lines(self.marked(self.glyphs.failed, theme.error, body))
    }

    /// A status update or another system line.
    pub fn system(&self, label: &str, message: &str) -> Rendered {
        let theme = self.theme;
        let mut text = one_line(label);
        if !text.is_empty() && !message.trim().is_empty() {
            text.push_str(": ");
        }
        text.push_str(message.trim());
        if text.is_empty() {
            return Rendered::default();
        }
        let body = markdown::render_plain(&text, self.body_width(), theme.dim)
            .into_iter()
            .map(|l| l.spans)
            .collect();
        Rendered::lines(self.marked(self.glyphs.bullet, theme.dim, body))
    }

    /// A compaction marker item: the input of a compaction turn
    /// (`/compact`, shown as a system line, never as a user message) or the
    /// summary that replaced older conversation in the model view
    /// (`✻ Conversation compacted`, with the token estimates before and
    /// after from the `context.compacted` event or the summary itself).
    pub fn compaction(&self, item: &ItemView, marker: &CompactionMarker) -> Rendered {
        let theme = self.theme;
        let glyphs = self.glyphs;
        let arrow = if glyphs.up == "↑" { "→" } else { "->" };
        let line = |text: String, style: Style| {
            let body = rich::hard_wrap(&text, style, self.body_width());
            self.marked(glyphs.compacted, theme.accent, body)
        };
        match marker {
            CompactionMarker::Skipped { reason } => {
                let reason = if reason.is_empty() {
                    "nothing to compact"
                } else {
                    reason.as_str()
                };
                Rendered::lines(self.result(vec![Line::styled(
                    format!("Compaction skipped: {}", one_line(reason)),
                    theme.dim,
                )]))
            }
            CompactionMarker::Request { instructions } => {
                let mut text = "Compaction requested".to_owned();
                if let Some(focus) = instructions {
                    text.push_str(&format!(": {}", one_line(focus)));
                }
                let mut lines = line(text, theme.dim);
                // A daemon that records the skip durably renders it as its
                // own item; the event note covers older daemons.
                let durable = self.view.items.iter().any(|other| {
                    other.item.turn_id == item.item.turn_id
                        && crate::state::controls::is_compaction_skip(&other.item)
                });
                let skipped = self.view.compactions.iter().rev().find(|note| {
                    !durable
                        && note.skipped
                        && note.turn_id.is_some()
                        && note.turn_id == item.item.turn_id
                });
                if let Some(note) = skipped {
                    let reason = note
                        .reason
                        .clone()
                        .unwrap_or_else(|| "nothing to compact".to_owned());
                    lines.extend(self.result(vec![Line::styled(
                        format!("Compaction skipped: {}", one_line(&reason)),
                        theme.dim,
                    )]));
                }
                Rendered::lines(lines)
            }
            CompactionMarker::Summary {
                trigger,
                tokens_before,
                tokens_after,
                covered_items,
            } => {
                let id = item.item.id.as_str();
                let note = self
                    .view
                    .compactions
                    .iter()
                    .rev()
                    .find(|note| !note.skipped && note.item_id.as_deref() == Some(id));
                let before = note.and_then(|n| n.tokens_before).or(*tokens_before);
                let after = note.and_then(|n| n.tokens_after).or(*tokens_after);
                let trigger = note
                    .and_then(|n| n.trigger.clone())
                    .or_else(|| trigger.clone());
                let mut text = "Conversation compacted".to_owned();
                if let (Some(before), Some(after)) = (before, after) {
                    text.push_str(&format!(
                        "{}{} {arrow} {} tokens",
                        glyphs.middot,
                        count(before),
                        count(after)
                    ));
                }
                if let Some(items) = covered_items {
                    text.push_str(&format!("{}{items} items summarised", glyphs.middot));
                }
                if trigger.as_deref() == Some("automatic") {
                    text.push_str(&format!("{}automatic", glyphs.middot));
                }
                Rendered::lines(line(text, theme.base))
            }
        }
    }

    /// An entry this client has no native presentation for: its raw kind
    /// and fallback text.
    pub fn other(&self, item: &ItemView) -> Rendered {
        let kind = item.item.kind.to_string().replace('_', " ");
        let mut text = item.item.fallback_text();
        if text.chars().count() > 2_000 {
            text = text.chars().take(2_000).collect();
            text.push_str(self.glyphs.ellipsis);
        }
        self.system(&kind, &text)
    }

    /// An older transcript entry loaded with `/history`.
    pub fn history(&self, entry: &TranscriptEntry) -> Rendered {
        let label = entry.kind.as_str().replace('_', " ");
        self.system(&label, &entry.display_text())
    }

    /// The note at the top when the server holds older history.
    pub fn history_note(&self) -> Rendered {
        self.system("", "older history is not loaded (/history loads a page)")
    }

    /// What is worth saying when a turn ends: how long it took and what it
    /// used, or why it stopped.
    pub fn turn_end(&self, turn: &Turn) -> Rendered {
        let theme = self.theme;
        let middot = self.glyphs.middot;
        match turn.status {
            TurnStatus::Failed => {
                let (kind, message, retryable) = turn.error.as_ref().map_or_else(
                    || ("turn failed".to_owned(), String::new(), false),
                    |error| {
                        let kind = serde_json::to_value(error.kind)
                            .ok()
                            .and_then(|kind| kind.as_str().map(|k| k.replace('_', " ")))
                            .unwrap_or_else(|| "unknown".to_owned());
                        (
                            format!("turn failed: {kind}"),
                            error.message.clone(),
                            error.retryable,
                        )
                    },
                );
                self.error(&kind, &message, retryable)
            }
            TurnStatus::Interrupted | TurnStatus::Cancelled => {
                let word = if turn.status == TurnStatus::Interrupted {
                    "interrupted"
                } else {
                    "cancelled"
                };
                Rendered::lines(self.marked(
                    self.glyphs.cancelled,
                    theme.warn,
                    vec![vec![Span::styled(format!("turn {word}"), theme.warn)]],
                ))
            }
            TurnStatus::Completed => {
                let mut parts = Vec::new();
                if let Some(label) = turn
                    .started_at
                    .zip(turn.completed_at)
                    .and_then(|(start, end)| duration_label(start, end))
                {
                    parts.push(format!("completed in {label}"));
                }
                if let Some(usage) = &turn.token_usage {
                    parts.push(format!(
                        "{} tokens",
                        tokens_label(usage.input_tokens, usage.output_tokens)
                    ));
                }
                if let Some(cost) = &turn.cost_usage {
                    parts.push(cost_label(&cost.currency, cost.micros));
                }
                if parts.is_empty() {
                    return Rendered::default();
                }
                let spans = rich::truncate(
                    vec![Span::styled(parts.join(middot), theme.dim)],
                    self.body_width(),
                    self.glyphs.ellipsis,
                );
                Rendered::lines(vec![Line::from(
                    std::iter::once(Span::raw("  "))
                        .chain(spans)
                        .collect::<Vec<_>>(),
                )])
            }
            _ => Rendered::default(),
        }
    }
}
