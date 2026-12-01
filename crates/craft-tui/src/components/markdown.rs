//! Markdown to styled terminal lines.
//!
//! `pulldown-cmark` parses (CommonMark plus tables, strikethrough and task
//! lists); this module owns the presentation: headings, emphasis, inline
//! code, fenced code with a language label and a gutter, nested lists, block
//! quotes, tables that degrade to `key: value` rows when they do not fit, and
//! links shown as text plus target. Every colour comes from a theme token and
//! every symbol from the glyph set.
//!
//! Guarantees (checked by property tests): rendering never panics, and no
//! line is wider than the requested width (for widths of at least two cells).
//!
//! # Streaming
//!
//! [`render_streaming`] renders text that is still being written. The source
//! is cut at *stable boundaries* (a blank line outside a code fence, followed
//! by a line that starts a new top-level block); everything before the last
//! boundary is rendered once and kept in the [`StreamState`], and only the
//! open block after it is parsed again when more text arrives. An unterminated
//! fence is shown as code so far, without highlighting until it closes.

use std::hash::{Hash, Hasher};

use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::highlight::{Highlighter, Lookup, TokenClass};
use super::rich::{self, LineBuilder, Piece};
use crate::themes::{Glyphs, Theme};

/// Columns a tab in code is expanded to.
const TAB: usize = 4;
/// Narrowest text column that still gets list and quote prefixes.
const MIN_TEXT: usize = 6;

/// What the renderer needs besides the text.
#[derive(Debug, Clone, Copy)]
pub struct RenderOptions<'a> {
    /// Maximum line width in cells.
    pub width: usize,
    /// Theme tokens.
    pub theme: &'a Theme,
    /// Glyph set.
    pub glyphs: Glyphs,
    /// Highlighting service; `None` disables highlighting.
    pub highlighter: Option<&'a Highlighter>,
    /// Style of ordinary text.
    pub base: Style,
}

/// The lines of a rendered document.
#[derive(Debug, Clone, Default)]
pub struct Rendered {
    /// The lines, each at most `width` cells wide.
    pub lines: Vec<Line<'static>>,
    /// A code block was drawn plain because its highlighting is not ready.
    pub pending_highlight: bool,
}

#[derive(Debug)]
enum Container {
    Quote,
    Item { marker: String, used: bool },
}

#[derive(Debug, Default)]
struct Table {
    alignments: Vec<Alignment>,
    header: Vec<Vec<Piece>>,
    rows: Vec<Vec<Vec<Piece>>>,
    row: Vec<Vec<Piece>>,
}

struct Renderer<'a> {
    o: RenderOptions<'a>,
    /// The last code block of the document is still open (streaming).
    open_fence: bool,
    out: Vec<Line<'static>>,
    inline: Vec<Piece>,
    styles: Vec<Style>,
    containers: Vec<Container>,
    /// Per open list: the next number (ordered lists) and the items so far.
    lists: Vec<(Option<u64>, usize)>,
    links: Vec<(String, usize)>,
    code: Option<(String, String)>,
    table: Option<Table>,
    gap: bool,
    pending_highlight: bool,
}

fn token_style(theme: &Theme, class: TokenClass) -> Style {
    match class {
        TokenClass::Plain => theme.code_block,
        TokenClass::Keyword => theme.syn_keyword,
        TokenClass::String => theme.syn_string,
        TokenClass::Comment => theme.syn_comment,
        TokenClass::Number => theme.syn_number,
        TokenClass::Type => theme.syn_type,
        TokenClass::Function => theme.syn_function,
        TokenClass::Constant => theme.syn_constant,
    }
}

fn pieces_width(pieces: &[Piece]) -> usize {
    pieces.iter().map(|(text, _)| rich::width(text)).sum()
}

fn pieces_text(pieces: &[Piece]) -> String {
    pieces.iter().map(|(text, _)| text.as_str()).collect()
}

impl<'a> Renderer<'a> {
    fn new(o: RenderOptions<'a>, open_fence: bool) -> Self {
        Self {
            o,
            open_fence,
            out: Vec::new(),
            inline: Vec::new(),
            styles: vec![o.base],
            containers: Vec::new(),
            lists: Vec::new(),
            links: Vec::new(),
            code: None,
            table: None,
            gap: false,
            pending_highlight: false,
        }
    }

    fn style(&self) -> Style {
        self.styles.last().copied().unwrap_or(self.o.base)
    }

    fn push_style(&mut self, patch: impl FnOnce(Style) -> Style) {
        let style = patch(self.style());
        self.styles.push(style);
    }

    fn pop_style(&mut self) {
        if self.styles.len() > 1 {
            self.styles.pop();
        }
    }

    fn text(&mut self, text: &str) {
        let style = self.style();
        let clean = rich::clean(text, TAB);
        if !clean.is_empty() {
            self.inline.push((clean, style));
        }
    }

    /// The prefix of the next block: `first` for its first line, `rest` for
    /// the following ones. Prefixes are dropped when they would leave too
    /// little room for text.
    fn prefixes(&mut self) -> (Vec<Span<'static>>, Vec<Span<'static>>) {
        let gutter = self.o.theme.gutter;
        let mut first = Vec::new();
        let mut rest = Vec::new();
        for container in &mut self.containers {
            match container {
                Container::Quote => {
                    let bar = Span::styled(format!("{} ", self.o.glyphs.quote), gutter);
                    first.push(bar.clone());
                    rest.push(bar);
                }
                Container::Item { marker, used } => {
                    let blank = " ".repeat(rich::width(marker));
                    if *used {
                        first.push(Span::raw(blank.clone()));
                    } else {
                        first.push(Span::styled(marker.clone(), gutter));
                        *used = true;
                    }
                    rest.push(Span::raw(blank));
                }
            }
        }
        if rich::spans_width(&first) + MIN_TEXT > self.o.width {
            return (Vec::new(), Vec::new());
        }
        (first, rest)
    }

    fn blank(&mut self) {
        if self.gap && !self.out.is_empty() {
            // Inside a quote the bar continues through the blank line.
            let quotes = self
                .containers
                .iter()
                .filter(|c| matches!(c, Container::Quote))
                .count();
            let bar = format!("{} ", self.o.glyphs.quote).repeat(quotes);
            if quotes > 0 && rich::width(&bar) + MIN_TEXT <= self.o.width {
                self.out.push(Line::from(Span::styled(
                    bar.trim_end().to_owned(),
                    self.o.theme.gutter,
                )));
            } else {
                self.out.push(Line::default());
            }
        }
        self.gap = false;
    }

    fn emit_wrapped(&mut self, pieces: &[Piece]) {
        self.blank();
        let (first, rest) = self.prefixes();
        let room = self
            .o
            .width
            .saturating_sub(rich::spans_width(&first))
            .max(1);
        let lines = rich::wrap(pieces, room);
        self.out.extend(rich::prefixed(lines, &first, &rest));
        self.gap = true;
    }

    fn flush_inline(&mut self) {
        if self.inline.is_empty() {
            return;
        }
        let pieces = std::mem::take(&mut self.inline);
        self.emit_wrapped(&pieces);
    }

    fn emit_code(&mut self, language: &str, code: &str, highlight: bool) {
        self.blank();
        let theme = self.o.theme;
        let (first, rest) = self.prefixes();
        let gutter = Span::styled(format!("{} ", self.o.glyphs.code), theme.gutter);
        let gutter_width = rich::spans_width(std::slice::from_ref(&gutter));
        let prefix_width = rich::spans_width(&first);
        let with_gutter = prefix_width + gutter_width + MIN_TEXT <= self.o.width;
        let room = if with_gutter {
            self.o.width - prefix_width - gutter_width
        } else {
            self.o.width.saturating_sub(prefix_width).max(1)
        };
        let mut lead = first;
        let label = language.split([',', ' ']).next().unwrap_or_default();
        if !label.is_empty() {
            let mut line = std::mem::replace(&mut lead, rest.clone());
            line.extend(rich::truncate(
                vec![Span::styled(rich::clean(label, 1), theme.dim)],
                self.o.width.saturating_sub(prefix_width).max(1),
                self.o.glyphs.ellipsis,
            ));
            self.out.push(Line::from(line));
        }
        let code = code.strip_suffix('\n').unwrap_or(code);
        let tokens = match self.o.highlighter {
            Some(highlighter) if highlight && !label.is_empty() => {
                match highlighter.lookup(label, code) {
                    Lookup::Ready(result) if result.recognised => Some(result),
                    Lookup::Ready(_) | Lookup::Skipped => None,
                    Lookup::Pending => {
                        self.pending_highlight = true;
                        None
                    }
                }
            }
            _ => None,
        };
        for (index, source) in code.split('\n').enumerate() {
            let mut builder = LineBuilder::new(room);
            match tokens.as_ref().and_then(|t| t.lines.get(index)) {
                Some(line) => {
                    for (class, text) in line {
                        builder.push_hard(&rich::clean(text, TAB), token_style(theme, *class));
                    }
                }
                None => builder.push_hard(&rich::clean(source, TAB), theme.code_block),
            }
            for spans in builder.finish(true) {
                let mut line = std::mem::replace(&mut lead, rest.clone());
                if with_gutter {
                    line.push(gutter.clone());
                }
                line.extend(spans);
                self.out.push(Line::from(line));
            }
        }
        self.gap = true;
    }

    fn emit_rule(&mut self) {
        self.blank();
        let (first, _) = self.prefixes();
        let room = self.o.width.saturating_sub(rich::spans_width(&first));
        let mut line = first;
        line.push(Span::styled(
            self.o.glyphs.rule.repeat(room.min(48)),
            self.o.theme.gutter,
        ));
        self.out.push(Line::from(line));
        self.gap = true;
    }

    fn emit_table(&mut self, table: Table) {
        let theme = self.o.theme;
        let glyphs = self.o.glyphs;
        let columns = table
            .rows
            .iter()
            .map(Vec::len)
            .chain([table.header.len()])
            .max()
            .unwrap_or(0);
        if columns == 0 {
            return;
        }
        let flat = |cell: &Vec<Piece>| -> Vec<Piece> {
            cell.iter()
                .map(|(text, style)| (text.replace('\n', " "), *style))
                .collect()
        };
        let header: Vec<Vec<Piece>> = table.header.iter().map(flat).collect();
        let rows: Vec<Vec<Vec<Piece>>> = table
            .rows
            .iter()
            .map(|row| row.iter().map(flat).collect())
            .collect();
        let mut widths = vec![1usize; columns];
        for row in rows.iter().chain([&header]) {
            for (index, cell) in row.iter().enumerate() {
                widths[index] = widths[index].max(pieces_width(cell));
            }
        }
        self.blank();
        let (first, rest) = self.prefixes();
        let room = self.o.width.saturating_sub(rich::spans_width(&first));
        let grid = widths.iter().sum::<usize>() + 3 * (columns - 1);
        let mut lead = first;
        if grid <= room {
            let cross = if glyphs.rule == "-" { "+" } else { "┼" };
            let bar = Span::styled(format!(" {} ", glyphs.code), theme.gutter);
            let empty: Vec<Piece> = Vec::new();
            let grid_row = |row: &Vec<Vec<Piece>>, bold: bool| -> Vec<Span<'static>> {
                let mut line = Vec::new();
                for (index, width) in widths.iter().enumerate() {
                    if index > 0 {
                        line.push(bar.clone());
                    }
                    let cell = row.get(index).unwrap_or(&empty);
                    let used = pieces_width(cell);
                    let slack = width - used.min(*width);
                    let (left, right) = match table.alignments.get(index) {
                        Some(Alignment::Right) => (slack, 0),
                        Some(Alignment::Center) => (slack / 2, slack - slack / 2),
                        _ => (0, slack),
                    };
                    if left > 0 {
                        line.push(Span::raw(" ".repeat(left)));
                    }
                    for (text, style) in cell {
                        let style = if bold {
                            style.add_modifier(Modifier::BOLD)
                        } else {
                            *style
                        };
                        line.push(Span::styled(text.clone(), style));
                    }
                    // Trailing padding of the last column is noise.
                    if right > 0 && index + 1 < columns {
                        line.push(Span::raw(" ".repeat(right)));
                    }
                }
                line
            };
            let mut lines = vec![grid_row(&header, true)];
            let rule: Vec<String> = widths.iter().map(|w| glyphs.rule.repeat(*w)).collect();
            lines.push(vec![Span::styled(
                rule.join(&format!("{}{cross}{}", glyphs.rule, glyphs.rule)),
                theme.gutter,
            )]);
            lines.extend(rows.iter().map(|row| grid_row(row, false)));
            for spans in lines {
                let mut line = std::mem::replace(&mut lead, rest.clone());
                line.extend(spans);
                self.out.push(Line::from(line));
            }
        } else {
            // Too wide: one `header: value` row per cell, records separated
            // by a blank line. Nothing is cut and nothing scrolls sideways.
            let bold = self.o.base.add_modifier(Modifier::BOLD);
            for (number, row) in rows.iter().enumerate() {
                if number > 0 {
                    self.out.push(Line::from(rest.clone()));
                }
                for (index, cell) in row.iter().enumerate() {
                    let mut pieces: Vec<Piece> = Vec::new();
                    let name = header
                        .get(index)
                        .map(|h| pieces_text(h))
                        .unwrap_or_default();
                    if !name.is_empty() {
                        pieces.push((format!("{name}: "), bold));
                    }
                    pieces.extend(cell.iter().cloned());
                    for spans in rich::wrap(&pieces, room.max(1)) {
                        let mut line = std::mem::replace(&mut lead, rest.clone());
                        line.extend(spans);
                        self.out.push(Line::from(line));
                    }
                }
            }
            if rows.is_empty() {
                let pieces: Vec<Piece> = header
                    .iter()
                    .enumerate()
                    .flat_map(|(index, cell)| {
                        let mut cell = cell.clone();
                        if index > 0 {
                            cell.insert(0, (glyphs.middot.to_owned(), theme.gutter));
                        }
                        cell
                    })
                    .collect();
                for spans in rich::wrap(&pieces, room.max(1)) {
                    let mut line = std::mem::replace(&mut lead, rest.clone());
                    line.extend(spans);
                    self.out.push(Line::from(line));
                }
            }
        }
        self.gap = true;
    }

    fn start(&mut self, tag: Tag<'_>) {
        let theme = self.o.theme;
        match tag {
            Tag::Paragraph => {}
            Tag::Heading { level, .. } => {
                self.flush_inline();
                let style = match level {
                    HeadingLevel::H1 => theme.heading.add_modifier(Modifier::UNDERLINED),
                    HeadingLevel::H2 => theme.heading,
                    _ => self.o.base.add_modifier(Modifier::BOLD),
                };
                self.styles.push(style);
            }
            Tag::BlockQuote(_) => {
                self.flush_inline();
                self.blank();
                self.containers.push(Container::Quote);
                self.push_style(|style| style.patch(theme.quote));
            }
            Tag::CodeBlock(kind) => {
                self.flush_inline();
                let language = match kind {
                    CodeBlockKind::Fenced(info) => info.to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((language, String::new()));
            }
            Tag::List(start) => {
                self.flush_inline();
                if !self.lists.is_empty() {
                    self.gap = false;
                }
                self.lists.push((start, 0));
            }
            Tag::Item => {
                self.flush_inline();
                let nested = self.lists.len() > 1;
                let bullet = format!("{} ", self.o.glyphs.bullet);
                let (marker, first_item) = match self.lists.last_mut() {
                    Some((number, items)) => {
                        let first_item = *items == 0;
                        *items += 1;
                        let marker = match number {
                            Some(number) => {
                                let marker = format!("{number}. ");
                                *number += 1;
                                marker
                            }
                            None => bullet,
                        };
                        (marker, first_item)
                    }
                    None => (bullet, true),
                };
                // Only the first item of a top-level list is set off from
                // what precedes it; the items themselves are tight.
                if nested || !first_item {
                    self.gap = false;
                }
                self.containers.push(Container::Item {
                    marker,
                    used: false,
                });
            }
            Tag::Emphasis => self.push_style(|s| s.add_modifier(Modifier::ITALIC)),
            Tag::Strong => self.push_style(|s| s.add_modifier(Modifier::BOLD)),
            Tag::Strikethrough => self.push_style(|s| s.add_modifier(Modifier::CROSSED_OUT)),
            Tag::Link { dest_url, .. } => {
                self.links.push((dest_url.to_string(), self.inline.len()));
                self.push_style(|s| s.patch(theme.link));
            }
            Tag::Image { dest_url, .. } => {
                let style = self.style();
                self.inline.push(("[image: ".to_owned(), style));
                self.links.push((dest_url.to_string(), self.inline.len()));
                self.styles.push(style);
            }
            Tag::Table(alignments) => {
                self.flush_inline();
                self.table = Some(Table {
                    alignments,
                    ..Table::default()
                });
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd, last: bool) {
        match tag {
            TagEnd::Paragraph => {
                if self.table.is_none() {
                    self.flush_inline();
                }
            }
            TagEnd::Heading(_) => {
                self.flush_inline();
                self.pop_style();
            }
            TagEnd::BlockQuote(_) => {
                self.flush_inline();
                self.pop_style();
                self.containers.pop();
                self.gap = true;
            }
            TagEnd::CodeBlock => {
                if let Some((language, code)) = self.code.take() {
                    let open = self.open_fence && last;
                    self.emit_code(&language, &code, !open);
                }
            }
            TagEnd::List(_) => {
                self.flush_inline();
                self.lists.pop();
                self.gap = self.lists.is_empty();
            }
            TagEnd::Item => {
                self.flush_inline();
                // An empty item still shows its marker.
                if let Some(Container::Item { used: false, .. }) = self.containers.last() {
                    self.emit_wrapped(&[]);
                }
                self.containers.pop();
                self.gap = false;
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => self.pop_style(),
            TagEnd::Link | TagEnd::Image => {
                self.pop_style();
                let image = tag == TagEnd::Image;
                if let Some((url, from)) = self.links.pop() {
                    let shown: String =
                        self.inline.get(from..).map(pieces_text).unwrap_or_default();
                    let url = rich::clean(&url, 1);
                    let style = self.style();
                    if image {
                        self.inline.push(("]".to_owned(), style));
                    }
                    if !url.is_empty() && shown.trim() != url {
                        self.inline.push((format!(" ({url})"), self.o.theme.dim));
                    }
                }
            }
            TagEnd::TableCell => {
                let cell = std::mem::take(&mut self.inline);
                if let Some(table) = self.table.as_mut() {
                    table.row.push(cell);
                }
            }
            TagEnd::TableHead => {
                if let Some(table) = self.table.as_mut() {
                    table.header = std::mem::take(&mut table.row);
                }
            }
            TagEnd::TableRow => {
                if let Some(table) = self.table.as_mut() {
                    let row = std::mem::take(&mut table.row);
                    table.rows.push(row);
                }
            }
            TagEnd::Table => {
                self.inline.clear();
                if let Some(table) = self.table.take() {
                    self.emit_table(table);
                }
            }
            _ => {}
        }
    }

    fn event(&mut self, event: Event<'_>, last: bool) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag, last),
            Event::Text(text) => match self.code.as_mut() {
                Some((_, code)) => code.push_str(&text),
                None => self.text(&text),
            },
            Event::Code(code) => {
                let style = self.style().patch(self.o.theme.code);
                let clean = rich::clean(&code, TAB);
                if !clean.is_empty() {
                    self.inline.push((clean, style));
                }
            }
            Event::Html(html) | Event::InlineHtml(html) => self.text(&html),
            Event::SoftBreak => self.text(" "),
            Event::HardBreak => {
                let style = self.style();
                self.inline.push(("\n".to_owned(), style));
            }
            Event::Rule => {
                self.flush_inline();
                self.emit_rule();
            }
            Event::TaskListMarker(done) => {
                self.text(if done { "[x] " } else { "[ ] " });
            }
            Event::FootnoteReference(name) => self.text(&format!("[^{name}]")),
            _ => {}
        }
    }

    fn finish(mut self) -> Rendered {
        self.flush_inline();
        if let Some((language, code)) = self.code.take() {
            self.emit_code(&language, &code, false);
        }
        let width = self.o.width;
        let ellipsis = self.o.glyphs.ellipsis;
        // Safety net for the width guarantee; well-formed layout never
        // reaches it.
        let lines = self
            .out
            .into_iter()
            .map(|line| {
                if rich::line_width(&line) > width {
                    Line::from(rich::truncate(line.spans, width, ellipsis))
                } else {
                    line
                }
            })
            .collect();
        Rendered {
            lines,
            pending_highlight: self.pending_highlight,
        }
    }
}

fn render_document(text: &str, options: RenderOptions<'_>, open_fence: bool) -> Rendered {
    let mut renderer = Renderer::new(options, open_fence);
    let extensions =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut parser = Parser::new_ext(text, extensions).peekable();
    while let Some(event) = parser.next() {
        let last = parser.peek().is_none();
        renderer.event(event, last);
    }
    renderer.finish()
}

/// Renders a complete Markdown document.
#[must_use]
pub fn render(text: &str, options: RenderOptions<'_>) -> Rendered {
    if options.width == 0 {
        return Rendered::default();
    }
    render_document(text, options, false)
}

/// Renders text without Markdown interpretation: word-wrapped, sanitised.
#[must_use]
pub fn render_plain(text: &str, width: usize, style: Style) -> Vec<Line<'static>> {
    if width == 0 {
        return Vec::new();
    }
    text.split('\n')
        .flat_map(|line| rich::wrap(&[(rich::clean(line, TAB), style)], width))
        .map(Line::from)
        .collect()
}

/// What [`render_streaming`] keeps between calls for one message.
#[derive(Debug, Clone, Default)]
pub struct StreamState {
    committed: usize,
    committed_hash: u64,
    lines: Vec<Line<'static>>,
    layout: u64,
    pending_highlight: bool,
    epoch: u64,
    /// How often the committed prefix had to be thrown away (diagnostics and
    /// tests).
    pub resets: u64,
}

impl StreamState {
    /// Bytes of the source that are rendered and will not be parsed again.
    #[must_use]
    pub const fn committed_bytes(&self) -> usize {
        self.committed
    }
}

fn hash_bytes(text: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

fn layout_key(options: &RenderOptions<'_>) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    options.width.hash(&mut hasher);
    options.theme.id.hash(&mut hasher);
    options.glyphs.rule.hash(&mut hasher);
    options.highlighter.is_some().hash(&mut hasher);
    format!("{:?}{:?}", options.base, options.theme.code_block).hash(&mut hasher);
    hasher.finish()
}

fn fence_of(line: &str) -> Option<(char, usize, bool)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let body = &line[indent..];
    let marker = body.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let length = body.chars().take_while(|c| *c == marker).count();
    if length < 3 {
        return None;
    }
    let rest = body[length..].trim();
    Some((marker, length, rest.is_empty()))
}

fn starts_block(line: &str) -> bool {
    let Some(first) = line.chars().next() else {
        return false;
    };
    if first.is_whitespace() || matches!(first, '>' | '|') {
        return false;
    }
    // List items stay with their list so that numbering and spacing do not
    // change when the message completes.
    let bytes = line.as_bytes();
    if matches!(first, '-' | '*' | '+') && bytes.get(1).is_none_or(|b| *b == b' ') {
        return false;
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 && matches!(bytes.get(digits), Some(b'.' | b')')) {
        return false;
    }
    true
}

/// Scans `text` and returns the last stable boundary (a byte offset at which
/// a new top-level block starts after a blank line, outside any fence) and
/// whether the text ends inside an open fence.
fn scan(text: &str) -> (usize, bool) {
    let mut fence: Option<(char, usize)> = None;
    let mut boundary = 0usize;
    let mut previous_blank = false;
    let mut offset = 0usize;
    for line in text.split_inclusive('\n') {
        let content = line.trim_end_matches(['\n', '\r']);
        match (fence, fence_of(content)) {
            (None, Some((marker, length, _))) => {
                if previous_blank && offset > 0 {
                    boundary = offset;
                }
                fence = Some((marker, length));
            }
            (Some((marker, length)), Some((closing, closing_length, true)))
                if closing == marker && closing_length >= length =>
            {
                fence = None;
            }
            (None, None) if previous_blank && offset > 0 && starts_block(content) => {
                boundary = offset;
            }
            _ => {}
        }
        previous_blank = fence.is_none() && content.trim().is_empty();
        offset += line.len();
    }
    (boundary, fence.is_some())
}

/// Renders text that is still growing. See the module documentation.
pub fn render_streaming(
    text: &str,
    options: RenderOptions<'_>,
    state: &mut StreamState,
) -> Rendered {
    if options.width == 0 {
        return Rendered::default();
    }
    let layout = layout_key(&options);
    let epoch = options.highlighter.map_or(0, Highlighter::epoch);
    let valid = state.layout == layout
        && state.committed <= text.len()
        && text.is_char_boundary(state.committed)
        && hash_bytes(&text[..state.committed]) == state.committed_hash
        && !(state.pending_highlight && state.epoch != epoch);
    if !valid {
        let resets = state.resets + u64::from(state.committed > 0);
        *state = StreamState {
            layout,
            resets,
            ..StreamState::default()
        };
        state.committed_hash = hash_bytes("");
    }
    state.epoch = epoch;
    let (boundary, open_fence) = scan(&text[state.committed..]);
    if boundary > 0 {
        let chunk = &text[state.committed..state.committed + boundary];
        let rendered = render_document(chunk, options, false);
        if !state.lines.is_empty() && !rendered.lines.is_empty() {
            state.lines.push(Line::default());
        }
        state.lines.extend(rendered.lines);
        state.pending_highlight |= rendered.pending_highlight;
        state.committed += boundary;
        state.committed_hash = hash_bytes(&text[..state.committed]);
    }
    let tail = render_document(&text[state.committed..], options, open_fence);
    let mut lines = state.lines.clone();
    if !lines.is_empty() && !tail.lines.is_empty() {
        lines.push(Line::default());
    }
    lines.extend(tail.lines);
    Rendered {
        lines,
        pending_highlight: state.pending_highlight || tail.pending_highlight,
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn options(width: usize, theme: &Theme) -> RenderOptions<'_> {
        RenderOptions {
            width,
            theme,
            glyphs: Glyphs::UNICODE,
            highlighter: None,
            base: theme.base,
        }
    }

    fn text_of(rendered: &Rendered) -> Vec<String> {
        rendered.lines.iter().map(rich::line_text).collect()
    }

    fn lines(source: &str, width: usize) -> Vec<String> {
        let theme = Theme::dark();
        text_of(&render(source, options(width, &theme)))
    }

    fn find<'a>(rendered: &'a Rendered, needle: &str) -> &'a Span<'static> {
        rendered
            .lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content.contains(needle))
            .unwrap_or_else(|| panic!("no span contains {needle:?}"))
    }

    #[test]
    fn paragraphs_headings_and_emphasis() {
        let theme = Theme::dark();
        let rendered = render(
            "# Title\n\nSome **bold**, *italic*, ~~gone~~ and `code` text.\n\n### Small",
            options(60, &theme),
        );
        assert_eq!(
            text_of(&rendered),
            [
                "Title",
                "",
                "Some bold, italic, gone and code text.",
                "",
                "Small"
            ]
        );
        assert!(
            find(&rendered, "Title")
                .style
                .add_modifier
                .contains(Modifier::UNDERLINED)
        );
        assert!(
            find(&rendered, "bold")
                .style
                .add_modifier
                .contains(Modifier::BOLD)
        );
        assert!(
            find(&rendered, "italic")
                .style
                .add_modifier
                .contains(Modifier::ITALIC)
        );
        assert!(
            find(&rendered, "gone")
                .style
                .add_modifier
                .contains(Modifier::CROSSED_OUT)
        );
        assert_eq!(find(&rendered, "code").style.fg, theme.code.fg);
        assert!(
            find(&rendered, "Small")
                .style
                .add_modifier
                .contains(Modifier::BOLD)
        );
    }

    #[test]
    fn lists_nest_and_number() {
        let source = "Steps:\n\n1. first\n2. second\n   - nested a\n   - nested b\n3. third\n\n- [x] done\n- [ ] todo";
        assert_eq!(
            lines(source, 40),
            [
                "Steps:",
                "",
                "1. first",
                "2. second",
                "   • nested a",
                "   • nested b",
                "3. third",
                "",
                "• [x] done",
                "• [ ] todo",
            ]
        );
    }

    #[test]
    fn list_items_wrap_with_a_hanging_indent() {
        assert_eq!(
            lines("- alpha beta gamma delta", 14),
            ["• alpha beta", "  gamma delta"]
        );
    }

    #[test]
    fn block_quotes_carry_their_bar_on_every_line() {
        assert_eq!(
            lines("> quoted text that wraps\n>\n> second", 16),
            ["▎ quoted text", "▎ that wraps", "▎", "▎ second"]
        );
    }

    #[test]
    fn fenced_code_has_a_label_and_a_gutter_and_keeps_spacing() {
        let source = "Before\n\n```rust\nfn main() {\n\tlet x = 1;\n}\n```\n\nAfter";
        assert_eq!(
            lines(source, 40),
            [
                "Before",
                "",
                "rust",
                "│ fn main() {",
                "│     let x = 1;",
                "│ }",
                "",
                "After",
            ]
        );
        // Long code lines wrap inside the gutter instead of scrolling.
        assert_eq!(
            lines("```\nabcdefghijklmnop\n```", 10),
            ["│ abcdefgh", "│ ijklmnop"]
        );
    }

    #[test]
    fn code_is_highlighted_once_the_worker_has_run() {
        let theme = Theme::dark();
        let highlighter = Highlighter::default();
        let mut opts = options(60, &theme);
        opts.highlighter = Some(&highlighter);
        let source = "```rust\nfn main() { let n = 42; }\n```";
        let before = render(source, opts);
        assert!(before.pending_highlight);
        assert_eq!(find(&before, "fn main").style, theme.code_block);
        highlighter.run_pending(4);
        let after = render(source, opts);
        assert!(!after.pending_highlight);
        assert_eq!(find(&after, "fn").style, theme.syn_keyword);
        assert_eq!(find(&after, "42").style, theme.syn_number);
        assert_eq!(text_of(&before), text_of(&after), "same text either way");
    }

    #[test]
    fn links_show_text_and_target() {
        assert_eq!(
            lines(
                "See [the docs](https://example.com/docs) and <https://example.com>.",
                80
            ),
            ["See the docs (https://example.com/docs) and https://example.com."]
        );
        assert_eq!(
            lines("![diagram](img/a.png)", 80),
            ["[image: diagram] (img/a.png)"]
        );
    }

    #[test]
    fn tables_render_as_a_grid_when_they_fit() {
        let source = "| Name | Count |\n|:-----|------:|\n| alpha | 1 |\n| beta | 20 |";
        assert_eq!(
            lines(source, 40),
            [
                "Name  │ Count",
                "──────┼──────",
                "alpha │     1",
                "beta  │    20"
            ]
        );
    }

    #[test]
    fn wide_tables_fall_back_to_key_value_rows() {
        let source = "| Name | Description |\n|---|---|\n| alpha | the first letter of the greek alphabet |\n| beta | second |";
        let out = lines(source, 24);
        assert_eq!(
            out,
            [
                "Name: alpha",
                "Description: the first",
                "letter of the greek",
                "alphabet",
                "",
                "Name: beta",
                "Description: second",
            ]
        );
    }

    #[test]
    fn rules_html_and_control_characters() {
        let out = lines("a\n\n---\n\n<b>x</b> \u{1b}[31mred", 20);
        assert_eq!(out[2], "─".repeat(20));
        assert!(out.iter().all(|l| !l.chars().any(char::is_control)));
        assert!(out.last().unwrap().contains("<b>x</b>"));
    }

    #[test]
    fn ascii_glyphs_are_used_when_asked() {
        let theme = Theme::monochrome();
        let mut opts = options(30, &theme);
        opts.glyphs = Glyphs::ASCII;
        let out = text_of(&render(
            "- item\n\n> quote\n\n```sh\nls\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |",
            opts,
        ));
        assert!(out.iter().all(|line| line.is_ascii()), "{out:?}");
        assert!(out.contains(&"* item".to_owned()));
        assert!(out.contains(&"| quote".to_owned()));
        assert!(out.contains(&"| ls".to_owned()));
        assert!(out.contains(&"--+--".to_owned()));
    }

    #[test]
    fn partial_markdown_renders_sensibly() {
        // An unterminated fence is code so far.
        assert_eq!(
            lines("Look:\n\n```python\nprint(1)\nprint(", 40),
            ["Look:", "", "python", "│ print(1)", "│ print("]
        );
        // Unclosed emphasis and half a link are shown as typed.
        assert_eq!(lines("this is **bol", 40), ["this is **bol"]);
        assert_eq!(
            lines("see [the doc](http://exa", 40),
            ["see [the doc](http://exa"]
        );
        // Half a table row is still a table.
        let out = lines("| a | b |\n|---|---|\n| 1 |", 40);
        assert_eq!(out[0], "a │ b");
        assert_eq!(lines("", 40), Vec::<String>::new());
    }

    #[test]
    fn streaming_commits_closed_blocks_and_reparses_only_the_tail() {
        let theme = Theme::dark();
        let opts = options(50, &theme);
        let full = "First paragraph with **bold**.\n\nSecond paragraph.\n\n```rust\nfn a() {}\n\nfn b() {}\n```\n\nLast words";
        let mut state = StreamState::default();
        let mut committed = Vec::new();
        for end in 1..=full.len() {
            if !full.is_char_boundary(end) {
                continue;
            }
            let partial = render_streaming(&full[..end], opts, &mut state);
            assert_eq!(
                text_of(&partial),
                text_of(&render(&full[..end], opts)),
                "prefix of {end} bytes"
            );
            committed.push(state.committed_bytes());
        }
        assert!(committed.windows(2).all(|w| w[0] <= w[1]), "monotonic");
        assert_eq!(
            state.committed_bytes(),
            full.find("Last words").unwrap(),
            "everything before the open block is committed"
        );
        assert_eq!(state.resets, 0);
        // The blank line inside the fence was not taken for a boundary.
        assert!(!committed.contains(&full.find("fn b").unwrap()));
    }

    #[test]
    fn streaming_state_resets_when_the_text_or_layout_changes() {
        let theme = Theme::dark();
        let mut state = StreamState::default();
        let _ = render_streaming("one\n\ntwo\n\nthree", options(40, &theme), &mut state);
        assert!(state.committed_bytes() > 0);
        // Replaced text (not an extension of what was committed).
        let replaced = render_streaming("uno\n\ndos", options(40, &theme), &mut state);
        assert_eq!(text_of(&replaced), ["uno", "", "dos"]);
        assert_eq!(state.resets, 1);
        // A new width invalidates the committed lines too.
        let narrow = render_streaming("uno\n\ndos tres", options(4, &theme), &mut state);
        assert_eq!(text_of(&narrow), ["uno", "", "dos", "tres"]);
    }

    #[test]
    fn an_open_fence_is_not_queued_for_highlighting_until_it_closes() {
        let theme = Theme::dark();
        let highlighter = Highlighter::default();
        let mut opts = options(40, &theme);
        opts.highlighter = Some(&highlighter);
        let mut state = StreamState::default();
        let open = render_streaming("```rust\nfn main() {", opts, &mut state);
        assert!(!open.pending_highlight);
        assert!(!highlighter.has_pending());
        let closed = render_streaming("```rust\nfn main() {}\n```\n", opts, &mut state);
        assert!(closed.pending_highlight);
        assert!(highlighter.has_pending());
    }

    #[test]
    fn plain_rendering_wraps_and_sanitises() {
        let out: Vec<String> = render_plain("a *b*\n\tc \u{7}d", 20, Style::default())
            .iter()
            .map(rich::line_text)
            .collect();
        assert_eq!(out, ["a *b*", "    c d"]);
    }

    fn markdown_soup() -> impl Strategy<Value = String> {
        let fragment = prop_oneof![
            Just("# ".to_owned()),
            Just("\n".to_owned()),
            Just("\n\n".to_owned()),
            Just("```".to_owned()),
            Just("```rust\n".to_owned()),
            Just("- ".to_owned()),
            Just("  - ".to_owned()),
            Just("1. ".to_owned()),
            Just("> ".to_owned()),
            Just("| a | b |\n|---|---|\n".to_owned()),
            Just("| ".to_owned()),
            Just("**".to_owned()),
            Just("*".to_owned()),
            Just("`".to_owned()),
            Just("[x](".to_owned()),
            Just(")".to_owned()),
            Just("~~".to_owned()),
            Just("---\n".to_owned()),
            Just("\t".to_owned()),
            Just("日本語のテキスト".to_owned()),
            Just("👨‍👩‍👧‍👦".to_owned()),
            "[a-zA-Z0-9 ]{0,24}",
            "\\PC{0,12}",
        ];
        proptest::collection::vec(fragment, 0..40).prop_map(|parts| parts.concat())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(192))]

        #[test]
        fn rendering_never_panics_and_never_exceeds_the_width(
            source in markdown_soup(),
            width in 2usize..70,
            ascii in any::<bool>(),
        ) {
            let theme = Theme::dark();
            let mut opts = options(width, &theme);
            if ascii {
                opts.glyphs = Glyphs::ASCII;
            }
            let rendered = render(&source, opts);
            for line in &rendered.lines {
                prop_assert!(
                    rich::line_width(line) <= width,
                    "{:?} is wider than {width}",
                    rich::line_text(line)
                );
                prop_assert!(!rich::line_text(line).chars().any(char::is_control));
            }
        }

        #[test]
        fn streaming_never_panics_and_never_exceeds_the_width(
            source in markdown_soup(),
            width in 2usize..60,
            step in 1usize..17,
        ) {
            let theme = Theme::dark();
            let opts = options(width, &theme);
            let mut state = StreamState::default();
            let mut end = 0;
            while end < source.len() {
                end = (end + step).min(source.len());
                while !source.is_char_boundary(end) {
                    end += 1;
                }
                let rendered = render_streaming(&source[..end], opts, &mut state);
                for line in &rendered.lines {
                    prop_assert!(rich::line_width(line) <= width);
                }
                prop_assert!(state.committed_bytes() <= end);
            }
            prop_assert_eq!(state.resets, 0);
        }
    }
}
