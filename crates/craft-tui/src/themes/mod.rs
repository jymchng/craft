//! The centralized theme system (PRD 06 §12).
//!
//! Render code never hard-codes a colour or a border character: it asks the
//! active [`Theme`] for a *semantic token* (`theme.error`, `theme.focus`) and
//! the active [`Glyphs`] for symbols. That is what makes the high-contrast and
//! monochrome themes and the ASCII fallback (§11.2) work everywhere at once.
//!
//! * Built-in themes: [`Theme::dark`] (default), [`Theme::light`],
//!   [`Theme::high_contrast`], [`Theme::monochrome`].
//! * Custom themes: a [`ThemeSpec`] (plain data, typically from configuration)
//!   is validated by [`Theme::from_spec`]; an invalid spec is rejected with
//!   actionable [`ThemeIssue`]s and the caller keeps a safe built-in.
//! * [`ThemeRegistry`] holds every available theme by id.

use std::collections::BTreeMap;

use craft_protocol::dto::{RiskLevel, SessionStatus};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::border;

/// Identifier of a theme (`"dark"`, `"light"`, ...).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ThemeId(pub String);

impl ThemeId {
    /// Id of the default dark theme.
    pub const DARK: &'static str = "dark";
    /// Id of the light theme.
    pub const LIGHT: &'static str = "light";
    /// Id of the high-contrast theme.
    pub const HIGH_CONTRAST: &'static str = "high-contrast";
    /// Id of the monochrome theme.
    pub const MONOCHROME: &'static str = "monochrome";
}

impl From<&str> for ThemeId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl std::fmt::Display for ThemeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

macro_rules! theme_tokens {
    ($( $(#[$doc:meta])* $field:ident ),+ $(,)?) => {
        /// The semantic style tokens used by every component.
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub struct Theme {
            /// Theme id.
            pub id: ThemeId,
            $( $(#[$doc])* pub $field: Style, )+
        }

        impl Theme {
            /// Names of every token, as accepted by [`ThemeSpec`].
            pub const TOKENS: &'static [&'static str] = &[ $( stringify!($field) ),+ ];

            fn token_mut(&mut self, name: &str) -> Option<&mut Style> {
                match name {
                    $( stringify!($field) => Some(&mut self.$field), )+
                    _ => None,
                }
            }

            /// The style of a token by name.
            #[must_use]
            pub fn token(&self, name: &str) -> Option<Style> {
                match name {
                    $( stringify!($field) => Some(self.$field), )+
                    _ => None,
                }
            }

            /// Applies `map` to the style of every token.
            pub fn map_styles(&mut self, map: impl Fn(Style) -> Style) {
                $( self.$field = map(self.$field); )+
            }
        }
    };
}

theme_tokens! {
    /// Default text (foreground and background).
    base,
    /// Secondary text: ids, timestamps, hints.
    dim,
    /// Titles and highlighted labels.
    accent,
    /// Success status.
    ok,
    /// Warning status.
    warn,
    /// Error status.
    error,
    /// The selected row of a list.
    selection,
    /// The focused component (border or cursor line).
    focus,
    /// Borders of unfocused panels.
    border,
    /// User messages.
    user,
    /// Assistant messages.
    assistant,
    /// Tool calls, tool results and command output.
    tool,
    /// Added diff lines.
    diff_add,
    /// Removed diff lines.
    diff_del,
    /// Diff hunk headers.
    diff_hunk,
    /// Unchanged diff lines.
    diff_context,
    /// Line numbers in diffs and code.
    line_number,
    /// The header row (session context).
    header,
    /// The status row.
    status,
    /// The composer prompt glyph.
    prompt,
    /// The band behind a user message.
    user_band,
    /// Markdown headings.
    heading,
    /// Inline code.
    code,
    /// Text of a fenced code block without highlighting.
    code_block,
    /// Gutters of code blocks, results and quotes.
    gutter,
    /// Link targets.
    link,
    /// Block quotes.
    quote,
    /// The header line of the focused transcript item.
    focus_line,
    /// A count that needs attention (pending approvals).
    badge,
    /// Syntax: keywords and storage modifiers.
    syn_keyword,
    /// Syntax: string literals.
    syn_string,
    /// Syntax: comments.
    syn_comment,
    /// Syntax: numbers.
    syn_number,
    /// Syntax: type names.
    syn_type,
    /// Syntax: function names.
    syn_function,
    /// Syntax: constants and language literals.
    syn_constant,
}

/// The six tokens every other token of a built-in theme is derived from.
#[derive(Debug, Clone, Copy)]
struct CoreTokens {
    base: Style,
    dim: Style,
    accent: Style,
    ok: Style,
    warn: Style,
    error: Style,
}

/// How many colours the terminal can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ColorDepth {
    /// No colour: attributes only.
    None,
    /// The 16 ANSI colours.
    Ansi16,
    /// The 256-colour palette.
    Ansi256,
    /// 24-bit colour.
    TrueColor,
}

const ANSI16: [(Color, (u8, u8, u8)); 16] = [
    (Color::Black, (0, 0, 0)),
    (Color::Red, (205, 49, 49)),
    (Color::Green, (13, 188, 121)),
    (Color::Yellow, (229, 229, 16)),
    (Color::Blue, (36, 114, 200)),
    (Color::Magenta, (188, 63, 188)),
    (Color::Cyan, (17, 168, 205)),
    (Color::Gray, (204, 204, 204)),
    (Color::DarkGray, (102, 102, 102)),
    (Color::LightRed, (241, 76, 76)),
    (Color::LightGreen, (35, 209, 139)),
    (Color::LightYellow, (245, 245, 67)),
    (Color::LightBlue, (59, 142, 234)),
    (Color::LightMagenta, (214, 112, 214)),
    (Color::LightCyan, (41, 184, 219)),
    (Color::White, (255, 255, 255)),
];

fn indexed_rgb(index: u8) -> (u8, u8, u8) {
    match index {
        0..=15 => ANSI16[usize::from(index)].1,
        16..=231 => {
            let n = index - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
            (level(n / 36), level((n / 6) % 6), level(n % 6))
        }
        _ => {
            let gray = 8 + 10 * (index - 232);
            (gray, gray, gray)
        }
    }
}

fn nearest_ansi16(rgb: (u8, u8, u8)) -> Color {
    let distance = |candidate: (u8, u8, u8)| {
        let d = |a: u8, b: u8| (i32::from(a) - i32::from(b)).pow(2);
        d(candidate.0, rgb.0) + d(candidate.1, rgb.1) + d(candidate.2, rgb.2)
    };
    ANSI16
        .iter()
        .min_by_key(|(_, candidate)| distance(*candidate))
        .map_or(Color::Reset, |(color, _)| *color)
}

fn rgb_to_256(r: u8, g: u8, b: u8) -> u8 {
    if r == g && g == b {
        return match r {
            0..=7 => 16,
            248..=255 => 231,
            _ => 232 + (r - 8) / 10,
        };
    }
    let level = |v: u8| -> u8 {
        match v {
            0..=47 => 0,
            48..=114 => 1,
            _ => (v - 35) / 40,
        }
    };
    16 + 36 * level(r) + 6 * level(g) + level(b)
}

/// Maps a colour onto what a terminal of `depth` supports. Backgrounds that
/// have no close 16-colour equivalent are dropped (`Color::Reset`) rather
/// than replaced by a loud one.
fn downgrade(color: Color, depth: ColorDepth, background: bool) -> Color {
    match (color, depth) {
        (Color::Rgb(r, g, b), ColorDepth::Ansi256) => Color::Indexed(rgb_to_256(r, g, b)),
        (Color::Rgb(..) | Color::Indexed(16..=255), ColorDepth::Ansi16) if background => {
            Color::Reset
        }
        (Color::Rgb(r, g, b), ColorDepth::Ansi16) => nearest_ansi16((r, g, b)),
        (Color::Indexed(index), ColorDepth::Ansi16) => nearest_ansi16(indexed_rgb(index)),
        (other, _) => other,
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::dark()
    }
}

impl Theme {
    /// Fills the tokens that are derived from the core ones. Built-in themes
    /// then override the few that differ.
    fn derived(id: &str, core: CoreTokens) -> Self {
        let CoreTokens {
            base,
            dim,
            accent,
            ok,
            warn,
            error,
        } = core;
        let bold = Modifier::BOLD;
        Self {
            id: id.into(),
            base,
            dim,
            accent,
            ok,
            warn,
            error,
            selection: base.add_modifier(Modifier::REVERSED),
            focus: accent.remove_modifier(bold),
            border: dim,
            user: base.add_modifier(bold),
            assistant: accent,
            tool: base.add_modifier(bold),
            diff_add: ok,
            diff_del: error.remove_modifier(bold),
            diff_hunk: accent.remove_modifier(bold),
            diff_context: base,
            line_number: dim,
            header: dim,
            status: dim,
            prompt: accent,
            user_band: base.add_modifier(bold),
            heading: accent,
            code: warn,
            code_block: base,
            gutter: dim,
            link: accent
                .remove_modifier(bold)
                .add_modifier(Modifier::UNDERLINED),
            quote: dim.add_modifier(Modifier::ITALIC),
            focus_line: base.add_modifier(Modifier::REVERSED),
            badge: warn.add_modifier(bold),
            syn_keyword: accent.remove_modifier(bold),
            syn_string: ok,
            syn_comment: dim.add_modifier(Modifier::ITALIC),
            syn_number: warn,
            syn_type: base.add_modifier(bold),
            syn_function: base.add_modifier(bold),
            syn_constant: warn,
        }
    }

    /// The default theme, friendly to dark terminals. It uses 24-bit colour
    /// for a few subtle surfaces; [`Theme::adapted`] degrades those to 256 or
    /// 16 colours.
    #[must_use]
    pub fn dark() -> Self {
        let plain = Style::default();
        let teal = Color::Rgb(0x4e, 0xc9, 0xb0);
        let mut theme = Self::derived(
            ThemeId::DARK,
            CoreTokens {
                base: plain,
                dim: plain.fg(Color::DarkGray),
                accent: plain.fg(teal).add_modifier(Modifier::BOLD),
                ok: plain.fg(Color::Green),
                warn: plain.fg(Color::Yellow),
                error: plain.fg(Color::Red).add_modifier(Modifier::BOLD),
            },
        );
        theme.user = plain.fg(Color::White).add_modifier(Modifier::BOLD);
        theme.user_band = plain
            .fg(Color::White)
            .bg(Color::Rgb(0x2a, 0x2d, 0x36))
            .add_modifier(Modifier::BOLD);
        theme.assistant = plain.fg(teal);
        theme.tool = plain.add_modifier(Modifier::BOLD);
        theme.diff_hunk = plain.fg(Color::Cyan);
        theme.code = plain.fg(Color::Rgb(0xe5, 0xc0, 0x7b));
        theme.link = plain.fg(Color::Blue).add_modifier(Modifier::UNDERLINED);
        theme.syn_keyword = plain.fg(Color::Rgb(0xc5, 0x86, 0xc0));
        theme.syn_string = plain.fg(Color::Rgb(0xce, 0x91, 0x78));
        theme.syn_comment = plain
            .fg(Color::Rgb(0x6a, 0x99, 0x55))
            .add_modifier(Modifier::ITALIC);
        theme.syn_number = plain.fg(Color::Rgb(0xb5, 0xce, 0xa8));
        theme.syn_type = plain.fg(teal);
        theme.syn_function = plain.fg(Color::Rgb(0xdc, 0xdc, 0xaa));
        theme.syn_constant = plain.fg(Color::Rgb(0x56, 0x9c, 0xd6));
        theme
    }

    /// A theme for light terminal backgrounds.
    #[must_use]
    pub fn light() -> Self {
        let plain = Style::default().fg(Color::Black);
        let mut theme = Self::derived(
            ThemeId::LIGHT,
            CoreTokens {
                base: plain,
                dim: plain.fg(Color::Gray),
                accent: plain.fg(Color::Blue).add_modifier(Modifier::BOLD),
                ok: plain.fg(Color::Green),
                warn: plain.fg(Color::Magenta),
                error: plain.fg(Color::Red).add_modifier(Modifier::BOLD),
            },
        );
        theme.user_band = plain
            .bg(Color::Rgb(0xe8, 0xea, 0xee))
            .add_modifier(Modifier::BOLD);
        theme.assistant = plain.fg(Color::Blue);
        theme.code = plain.fg(Color::Rgb(0xa3, 0x15, 0x15));
        theme.syn_keyword = plain.fg(Color::Rgb(0x00, 0x00, 0xff));
        theme.syn_string = plain.fg(Color::Rgb(0xa3, 0x15, 0x15));
        theme.syn_comment = plain
            .fg(Color::Rgb(0x00, 0x80, 0x00))
            .add_modifier(Modifier::ITALIC);
        theme.syn_number = plain.fg(Color::Rgb(0x09, 0x86, 0x58));
        theme.syn_type = plain.fg(Color::Rgb(0x26, 0x7f, 0x99));
        theme.syn_function = plain.fg(Color::Rgb(0x79, 0x5e, 0x26));
        theme.syn_constant = plain.fg(Color::Rgb(0x00, 0x70, 0xc1));
        theme
    }

    /// Maximum contrast: bright colours on black, bold emphasis.
    #[must_use]
    pub fn high_contrast() -> Self {
        let plain = Style::default().fg(Color::White).bg(Color::Black);
        let bold = plain.add_modifier(Modifier::BOLD);
        let mut theme = Self::derived(
            ThemeId::HIGH_CONTRAST,
            CoreTokens {
                base: plain,
                dim: plain,
                accent: bold.fg(Color::LightYellow),
                ok: bold.fg(Color::LightGreen),
                warn: bold.fg(Color::LightYellow),
                error: bold.fg(Color::LightRed),
            },
        );
        theme.selection = Style::default()
            .fg(Color::Black)
            .bg(Color::White)
            .add_modifier(Modifier::BOLD);
        theme.focus_line = theme.selection;
        theme.focus = bold.fg(Color::LightYellow);
        theme.user = bold.fg(Color::LightCyan);
        theme.user_band = bold.fg(Color::LightCyan);
        theme.assistant = bold;
        theme.tool = bold.fg(Color::LightYellow);
        theme.diff_add = bold.fg(Color::LightGreen);
        theme.diff_del = bold.fg(Color::LightRed);
        theme.diff_hunk = bold.fg(Color::LightCyan);
        theme.quote = plain.add_modifier(Modifier::ITALIC);
        theme.syn_comment = plain.add_modifier(Modifier::ITALIC);
        theme.syn_keyword = bold.fg(Color::LightMagenta);
        theme.syn_string = plain.fg(Color::LightGreen);
        theme.syn_number = plain.fg(Color::LightCyan);
        theme.syn_constant = plain.fg(Color::LightCyan);
        theme
    }

    /// No colours at all (attributes only): `NO_COLOR` and dumb terminals.
    #[must_use]
    pub fn monochrome() -> Self {
        let plain = Style::default();
        let bold = plain.add_modifier(Modifier::BOLD);
        let mut theme = Self::derived(
            ThemeId::MONOCHROME,
            CoreTokens {
                base: plain,
                dim: plain.add_modifier(Modifier::DIM),
                accent: bold,
                ok: plain,
                warn: bold,
                error: bold.add_modifier(Modifier::UNDERLINED),
            },
        );
        theme.focus = bold;
        theme.border = plain;
        theme.user = bold;
        theme.assistant = plain;
        theme.tool = bold;
        theme.diff_add = bold;
        theme.diff_del = plain.add_modifier(Modifier::DIM);
        theme.diff_hunk = bold;
        theme.code = plain.add_modifier(Modifier::UNDERLINED);
        theme.syn_keyword = bold;
        theme.syn_string = plain;
        theme.syn_number = plain;
        theme.syn_constant = plain;
        theme
    }

    /// The theme as a terminal of `depth` can show it: 24-bit colours become
    /// the nearest 256-colour or 16-colour entry, subtle backgrounds are
    /// dropped below 256 colours, and without colour the monochrome theme is
    /// used (keeping the id).
    #[must_use]
    pub fn adapted(&self, depth: ColorDepth) -> Self {
        match depth {
            ColorDepth::TrueColor => self.clone(),
            ColorDepth::None => {
                if self.tokens_use_no_colour() {
                    return self.clone();
                }
                let mut mono = Self::monochrome();
                mono.id = self.id.clone();
                mono
            }
            ColorDepth::Ansi256 | ColorDepth::Ansi16 => {
                let mut theme = self.clone();
                theme.map_styles(|mut style| {
                    style.fg = style.fg.map(|c| downgrade(c, depth, false));
                    style.bg = style.bg.map(|c| downgrade(c, depth, true));
                    if style.bg == Some(Color::Reset) {
                        style.bg = None;
                    }
                    style
                });
                theme
            }
        }
    }

    fn tokens_use_no_colour(&self) -> bool {
        Self::TOKENS.iter().all(|name| {
            self.token(name)
                .is_some_and(|style| style.fg.is_none() && style.bg.is_none())
        })
    }

    /// The four built-in themes.
    #[must_use]
    pub fn builtins() -> Vec<Self> {
        vec![
            Self::dark(),
            Self::light(),
            Self::high_contrast(),
            Self::monochrome(),
        ]
    }

    /// Style of a session execution status.
    #[must_use]
    pub fn status(&self, status: SessionStatus) -> Style {
        match status {
            SessionStatus::Running | SessionStatus::Completed => self.ok,
            SessionStatus::WaitingForApproval
            | SessionStatus::WaitingForInput
            | SessionStatus::Recovering
            | SessionStatus::Interrupted => self.warn,
            SessionStatus::Failed => self.error,
            SessionStatus::Created
            | SessionStatus::Queued
            | SessionStatus::Archived
            | SessionStatus::Unknown => self.dim,
        }
    }

    /// Style of an approval risk level.
    #[must_use]
    pub fn risk(&self, risk: RiskLevel) -> Style {
        match risk {
            RiskLevel::Low => self.ok,
            RiskLevel::Medium | RiskLevel::Unknown => self.warn,
            RiskLevel::High | RiskLevel::Critical => self.error,
        }
    }

    /// Builds a custom theme from a validated spec.
    ///
    /// # Errors
    ///
    /// Every problem found (unknown base, unknown token, unparsable style).
    /// Nothing is applied partially: on error the caller keeps its fallback.
    pub fn from_spec(spec: &ThemeSpec, builtins: &[Self]) -> Result<Self, Vec<ThemeIssue>> {
        let mut issues = Vec::new();
        let id = spec.id.trim();
        if id.is_empty() || id.len() > 64 || id.chars().any(char::is_whitespace) {
            issues.push(ThemeIssue {
                theme: spec.id.clone(),
                token: None,
                problem: "theme id must be 1-64 characters without whitespace".to_owned(),
            });
        }
        let base_id = spec.base.as_deref().unwrap_or(ThemeId::DARK);
        let mut theme = match builtins.iter().find(|t| t.id.0 == base_id) {
            Some(base) => base.clone(),
            None => {
                issues.push(ThemeIssue {
                    theme: spec.id.clone(),
                    token: None,
                    problem: format!(
                        "unknown base theme `{base_id}` (use dark, light, high-contrast or monochrome)"
                    ),
                });
                Self::dark()
            }
        };
        theme.id = ThemeId(id.to_owned());
        for (name, value) in &spec.tokens {
            let style = match parse_style(value) {
                Ok(style) => style,
                Err(problem) => {
                    issues.push(ThemeIssue {
                        theme: spec.id.clone(),
                        token: Some(name.clone()),
                        problem,
                    });
                    continue;
                }
            };
            match theme.token_mut(name) {
                Some(slot) => *slot = style,
                None => issues.push(ThemeIssue {
                    theme: spec.id.clone(),
                    token: Some(name.clone()),
                    problem: format!("unknown token (known: {})", Self::TOKENS.join(", ")),
                }),
            }
        }
        if issues.is_empty() {
            Ok(theme)
        } else {
            Err(issues)
        }
    }
}

/// A user-defined theme as plain configuration data.
///
/// Each token value is a space-separated list of `fg=<color>`, `bg=<color>`
/// and modifiers (`bold`, `dim`, `italic`, `underlined`, `reversed`). Colours
/// are ANSI names (`red`, `light-blue`, `dark-gray`, ...), `#rrggbb` or an
/// indexed colour `0`-`255`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ThemeSpec {
    /// Id of the new theme.
    pub id: String,
    /// Built-in theme to start from (default `dark`).
    pub base: Option<String>,
    /// Token overrides.
    pub tokens: BTreeMap<String, String>,
}

/// One problem of a [`ThemeSpec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeIssue {
    /// The theme id as configured.
    pub theme: String,
    /// The offending token, if the problem is about one.
    pub token: Option<String>,
    /// What is wrong and what is accepted.
    pub problem: String,
}

impl std::fmt::Display for ThemeIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.token {
            Some(token) => write!(
                f,
                "theme `{}`, token `{token}`: {}",
                self.theme, self.problem
            ),
            None => write!(f, "theme `{}`: {}", self.theme, self.problem),
        }
    }
}

fn parse_color(text: &str) -> Result<Color, String> {
    if let Some(hex) = text.strip_prefix('#') {
        let value = u32::from_str_radix(hex, 16).ok().filter(|_| hex.len() == 6);
        return value
            .map(|v| Color::Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
            .ok_or_else(|| format!("`{text}` is not a #rrggbb colour"));
    }
    if let Ok(index) = text.parse::<u8>() {
        return Ok(Color::Indexed(index));
    }
    Ok(match text.to_ascii_lowercase().replace('_', "-").as_str() {
        "black" => Color::Black,
        "red" => Color::Red,
        "green" => Color::Green,
        "yellow" => Color::Yellow,
        "blue" => Color::Blue,
        "magenta" => Color::Magenta,
        "cyan" => Color::Cyan,
        "gray" | "grey" => Color::Gray,
        "dark-gray" | "dark-grey" => Color::DarkGray,
        "light-red" => Color::LightRed,
        "light-green" => Color::LightGreen,
        "light-yellow" => Color::LightYellow,
        "light-blue" => Color::LightBlue,
        "light-magenta" => Color::LightMagenta,
        "light-cyan" => Color::LightCyan,
        "white" => Color::White,
        "default" | "reset" => Color::Reset,
        other => return Err(format!("`{other}` is not a colour name, #rrggbb or 0-255")),
    })
}

fn parse_style(text: &str) -> Result<Style, String> {
    let mut style = Style::default();
    for part in text.split_whitespace() {
        if let Some(color) = part.strip_prefix("fg=") {
            style = style.fg(parse_color(color)?);
        } else if let Some(color) = part.strip_prefix("bg=") {
            style = style.bg(parse_color(color)?);
        } else {
            let modifier = match part.to_ascii_lowercase().as_str() {
                "bold" => Modifier::BOLD,
                "dim" => Modifier::DIM,
                "italic" => Modifier::ITALIC,
                "underlined" | "underline" => Modifier::UNDERLINED,
                "reversed" | "reverse" => Modifier::REVERSED,
                other => {
                    return Err(format!(
                        "`{other}` is not fg=<color>, bg=<color> or a modifier \
                         (bold, dim, italic, underlined, reversed)"
                    ));
                }
            };
            style = style.add_modifier(modifier);
        }
    }
    Ok(style)
}

/// Every theme available to this TUI instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeRegistry {
    themes: Vec<Theme>,
}

impl Default for ThemeRegistry {
    fn default() -> Self {
        Self {
            themes: Theme::builtins(),
        }
    }
}

impl ThemeRegistry {
    /// Registers (or replaces) a theme.
    pub fn register(&mut self, theme: Theme) {
        match self.themes.iter_mut().find(|t| t.id == theme.id) {
            Some(slot) => *slot = theme,
            None => self.themes.push(theme),
        }
    }

    /// Validates and registers a custom theme.
    ///
    /// # Errors
    ///
    /// The issues of an invalid spec; the registry is unchanged.
    pub fn register_spec(&mut self, spec: &ThemeSpec) -> Result<ThemeId, Vec<ThemeIssue>> {
        let theme = Theme::from_spec(spec, &Theme::builtins())?;
        let id = theme.id.clone();
        self.register(theme);
        Ok(id)
    }

    /// A theme by id.
    #[must_use]
    pub fn get(&self, id: &ThemeId) -> Option<&Theme> {
        self.themes.iter().find(|t| &t.id == id)
    }

    /// The theme `id`, or the default dark theme when it is unknown.
    #[must_use]
    pub fn get_or_default(&self, id: &ThemeId) -> Theme {
        self.get(id).cloned().unwrap_or_default()
    }

    /// Ids in registration order.
    #[must_use]
    pub fn ids(&self) -> Vec<ThemeId> {
        self.themes.iter().map(|t| t.id.clone()).collect()
    }

    /// The id after `current` (wrapping), for "cycle theme".
    #[must_use]
    pub fn next_after(&self, current: &ThemeId) -> ThemeId {
        let ids = self.ids();
        let index = ids.iter().position(|id| id == current).unwrap_or(0);
        ids.get((index + 1) % ids.len().max(1))
            .cloned()
            .unwrap_or_else(|| ThemeId::DARK.into())
    }
}

/// Symbols used by components, in a Unicode and an ASCII flavour (§11.2: the
/// TUI must not require Unicode box-drawing characters).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Glyphs {
    /// Border character set of panels and dialogs.
    pub border: border::Set<'static>,
    /// Marker of the selected row.
    pub pointer: &'static str,
    /// List bullet.
    pub bullet: &'static str,
    /// Truncation marker.
    pub ellipsis: &'static str,
    /// Breadcrumb separator.
    pub separator: &'static str,
    /// Tree branch prefix of a child row.
    pub branch: &'static str,
    /// "More content above" marker.
    pub up: &'static str,
    /// "More content below" marker.
    pub down: &'static str,
    /// Activity spinner frames.
    pub spinner: &'static [&'static str],
    /// Composer prompt and user message marker.
    pub prompt: &'static str,
    /// Marker of assistant text and of a completed activity.
    pub dot: &'static str,
    /// Marker of a pending activity.
    pub pending: &'static str,
    /// Marker of a running activity.
    pub running: &'static str,
    /// The other state of the running marker while it blinks.
    pub running_alt: &'static str,
    /// Marker of a failed activity.
    pub failed: &'static str,
    /// Marker of a cancelled activity.
    pub cancelled: &'static str,
    /// Marker of an activity waiting for approval.
    pub waiting: &'static str,
    /// Success mark.
    pub check: &'static str,
    /// Gutter that introduces the result of an activity.
    pub result: &'static str,
    /// Horizontal rule character.
    pub rule: &'static str,
    /// Bar of block quotes.
    pub quote: &'static str,
    /// Gutter of code blocks.
    pub code: &'static str,
    /// Marker of a reasoning summary.
    pub reasoning: &'static str,
    /// Warning sign.
    pub warning: &'static str,
    /// Separator between facts on one line (header, status line).
    pub middot: &'static str,
    /// Minus sign of removed lines.
    pub minus: &'static str,
    /// Marker of a conversation compaction.
    pub compacted: &'static str,
}

impl Glyphs {
    /// Unicode symbols.
    pub const UNICODE: Self = Self {
        border: border::ROUNDED,
        pointer: "▶",
        bullet: "•",
        ellipsis: "…",
        separator: " › ",
        branch: "└─ ",
        up: "↑",
        down: "↓",
        spinner: &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"],
        prompt: "❯",
        dot: "●",
        pending: "◇",
        running: "◆",
        running_alt: "◇",
        failed: "✘",
        cancelled: "⊘",
        waiting: "▲",
        check: "✔",
        result: "⎿",
        rule: "─",
        quote: "▎",
        code: "│",
        reasoning: "∴",
        warning: "⚠",
        middot: " · ",
        minus: "−",
        compacted: "✻",
    };

    /// 7-bit ASCII symbols.
    pub const ASCII: Self = Self {
        border: border::Set {
            top_left: "+",
            top_right: "+",
            bottom_left: "+",
            bottom_right: "+",
            vertical_left: "|",
            vertical_right: "|",
            horizontal_top: "-",
            horizontal_bottom: "-",
        },
        pointer: ">",
        bullet: "*",
        ellipsis: "...",
        separator: " > ",
        branch: "`- ",
        up: "^",
        down: "v",
        spinner: &["|", "/", "-", "\\"],
        prompt: ">",
        dot: "*",
        pending: "o",
        running: "*",
        running_alt: "o",
        failed: "x",
        cancelled: "-",
        waiting: "!",
        check: "ok",
        result: "`-",
        rule: "-",
        quote: "|",
        code: "|",
        reasoning: "~",
        warning: "!",
        middot: " - ",
        minus: "-",
        compacted: "*",
    };

    /// Picks the flavour for a terminal.
    #[must_use]
    pub const fn for_unicode(unicode: bool) -> Self {
        if unicode { Self::UNICODE } else { Self::ASCII }
    }

    /// Every symbol except the border set and the spinner frames.
    #[must_use]
    pub const fn symbols(&self) -> [&'static str; 25] {
        [
            self.pointer,
            self.bullet,
            self.ellipsis,
            self.separator,
            self.branch,
            self.up,
            self.down,
            self.prompt,
            self.dot,
            self.pending,
            self.running,
            self.running_alt,
            self.failed,
            self.cancelled,
            self.waiting,
            self.check,
            self.result,
            self.rule,
            self.quote,
            self.code,
            self.reasoning,
            self.warning,
            self.middot,
            self.minus,
            self.compacted,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(tokens: &[(&str, &str)]) -> ThemeSpec {
        ThemeSpec {
            id: "mine".into(),
            base: Some("light".into()),
            tokens: tokens
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        }
    }

    #[test]
    fn four_builtins_with_distinct_ids() {
        let ids: Vec<String> = Theme::builtins().into_iter().map(|t| t.id.0).collect();
        assert_eq!(ids, ["dark", "light", "high-contrast", "monochrome"]);
    }

    #[test]
    fn monochrome_uses_no_colour() {
        let theme = Theme::monochrome();
        for name in Theme::TOKENS {
            let style = theme.token(name).unwrap();
            assert_eq!((style.fg, style.bg), (None, None), "{name}");
        }
    }

    #[test]
    fn valid_custom_theme_overrides_tokens() {
        let theme = Theme::from_spec(
            &spec(&[
                ("accent", "fg=#ff8800 bold"),
                ("error", "fg=light-red bg=0 underlined"),
            ]),
            &Theme::builtins(),
        )
        .unwrap();
        assert_eq!(theme.id.0, "mine");
        assert_eq!(theme.accent.fg, Some(Color::Rgb(0xff, 0x88, 0x00)));
        assert!(theme.accent.add_modifier.contains(Modifier::BOLD));
        assert_eq!(theme.error.bg, Some(Color::Indexed(0)));
        assert_eq!(
            theme.user,
            Theme::light().user,
            "untouched tokens come from the base"
        );
    }

    #[test]
    fn invalid_custom_theme_is_rejected_with_actionable_issues() {
        let mut bad = spec(&[
            ("accent", "fg=chartreuse"),
            ("glow", "bold"),
            ("ok", "sparkly"),
        ]);
        bad.base = Some("solarized".into());
        let issues = Theme::from_spec(&bad, &Theme::builtins()).unwrap_err();
        let text: Vec<String> = issues.iter().map(ToString::to_string).collect();
        assert_eq!(issues.len(), 4, "{text:?}");
        assert!(
            text.iter()
                .any(|t| t.contains("unknown base theme `solarized`"))
        );
        assert!(
            text.iter()
                .any(|t| t.contains("`chartreuse` is not a colour"))
        );
        assert!(
            text.iter()
                .any(|t| t.contains("token `glow`: unknown token"))
        );
        assert!(text.iter().any(|t| t.contains("`sparkly` is not")));
    }

    #[test]
    fn registry_falls_back_safely() {
        let mut registry = ThemeRegistry::default();
        assert!(registry.register_spec(&spec(&[("ok", "fg=nope")])).is_err());
        assert_eq!(registry.ids().len(), 4, "invalid themes are not registered");
        let id = registry
            .register_spec(&spec(&[("ok", "fg=green")]))
            .unwrap();
        assert!(registry.get(&id).is_some());
        assert_eq!(registry.get_or_default(&"missing".into()).id.0, "dark");
        assert_eq!(registry.next_after(&"mine".into()).0, "dark");
        assert_eq!(registry.next_after(&"dark".into()).0, "light");
    }

    #[test]
    fn ascii_glyphs_are_ascii() {
        let g = Glyphs::ASCII;
        let borders = [
            g.border.top_left,
            g.border.horizontal_top,
            g.border.vertical_left,
        ];
        let symbols = g.symbols();
        assert!(
            symbols
                .iter()
                .chain(&borders)
                .chain(g.spinner)
                .all(|s| s.is_ascii())
        );
        // Status never depends on colour alone: every state has its own mark.
        for glyphs in [Glyphs::ASCII, Glyphs::UNICODE] {
            let states = [
                glyphs.pending,
                glyphs.running,
                glyphs.check,
                glyphs.failed,
                glyphs.cancelled,
                glyphs.waiting,
            ];
            for (index, state) in states.iter().enumerate() {
                assert!(!states[..index].contains(state), "{state} is ambiguous");
            }
        }
        assert_eq!(Glyphs::for_unicode(false), Glyphs::ASCII);
        assert_eq!(Glyphs::for_unicode(true), Glyphs::UNICODE);
    }

    #[test]
    fn themes_degrade_with_the_colour_depth() {
        let dark = Theme::dark();
        assert!(matches!(dark.user_band.bg, Some(Color::Rgb(..))));
        assert_eq!(dark.adapted(ColorDepth::TrueColor), dark);

        let indexed = dark.adapted(ColorDepth::Ansi256);
        for name in Theme::TOKENS {
            let style = indexed.token(name).unwrap();
            for color in [style.fg, style.bg].into_iter().flatten() {
                assert!(!matches!(color, Color::Rgb(..)), "{name}: {color:?}");
            }
        }
        assert!(matches!(indexed.user_band.bg, Some(Color::Indexed(_))));

        let basic = dark.adapted(ColorDepth::Ansi16);
        for name in Theme::TOKENS {
            let style = basic.token(name).unwrap();
            for color in [style.fg, style.bg].into_iter().flatten() {
                assert!(
                    !matches!(color, Color::Rgb(..) | Color::Indexed(_)),
                    "{name}: {color:?}"
                );
            }
        }
        assert_eq!(basic.user_band.bg, None, "subtle bands are dropped");
        assert!(basic.user_band.add_modifier.contains(Modifier::BOLD));

        let none = dark.adapted(ColorDepth::None);
        assert_eq!(none.id, dark.id);
        for name in Theme::TOKENS {
            let style = none.token(name).unwrap();
            assert_eq!((style.fg, style.bg), (None, None), "{name}");
        }
    }

    #[test]
    fn colour_conversions_are_sane() {
        assert_eq!(rgb_to_256(0, 0, 0), 16);
        assert_eq!(rgb_to_256(255, 255, 255), 231);
        assert_eq!(rgb_to_256(255, 0, 0), 196);
        assert_eq!(nearest_ansi16((250, 10, 10)), Color::Red);
        assert_eq!(nearest_ansi16((245, 80, 80)), Color::LightRed);
        assert_eq!(nearest_ansi16(indexed_rgb(46)), Color::Green);
        assert_eq!(
            downgrade(Color::Yellow, ColorDepth::Ansi16, true),
            Color::Yellow
        );
    }

    #[test]
    fn every_builtin_keeps_status_styles_distinct_from_plain_text() {
        for theme in Theme::builtins() {
            assert_ne!(theme.error, theme.base, "{}", theme.id);
            assert_ne!(theme.selection, theme.base, "{}", theme.id);
        }
    }
}
