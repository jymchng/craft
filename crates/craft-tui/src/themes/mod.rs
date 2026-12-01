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
}

impl Default for Theme {
    fn default() -> Self {
        Self::dark()
    }
}

impl Theme {
    /// The default dark theme (basic ANSI colours only, so it degrades well).
    #[must_use]
    pub fn dark() -> Self {
        let plain = Style::default();
        Self {
            id: ThemeId::DARK.into(),
            base: plain,
            dim: plain.fg(Color::DarkGray),
            accent: plain.fg(Color::Cyan).add_modifier(Modifier::BOLD),
            ok: plain.fg(Color::Green),
            warn: plain.fg(Color::Yellow),
            error: plain.fg(Color::Red).add_modifier(Modifier::BOLD),
            selection: plain.add_modifier(Modifier::REVERSED),
            focus: plain.fg(Color::Cyan),
            border: plain.fg(Color::DarkGray),
            user: plain.fg(Color::Blue).add_modifier(Modifier::BOLD),
            assistant: plain.fg(Color::Magenta).add_modifier(Modifier::BOLD),
            tool: plain.fg(Color::Yellow),
            diff_add: plain.fg(Color::Green),
            diff_del: plain.fg(Color::Red),
            diff_hunk: plain.fg(Color::Cyan),
        }
    }

    /// A theme for light terminal backgrounds.
    #[must_use]
    pub fn light() -> Self {
        let plain = Style::default().fg(Color::Black);
        Self {
            id: ThemeId::LIGHT.into(),
            base: plain,
            dim: plain.fg(Color::Gray),
            accent: plain.fg(Color::Blue).add_modifier(Modifier::BOLD),
            ok: plain.fg(Color::Green),
            warn: plain.fg(Color::Magenta),
            error: plain.fg(Color::Red).add_modifier(Modifier::BOLD),
            selection: plain.add_modifier(Modifier::REVERSED),
            focus: plain.fg(Color::Blue),
            border: plain.fg(Color::Gray),
            user: plain.fg(Color::Blue).add_modifier(Modifier::BOLD),
            assistant: plain.fg(Color::Magenta).add_modifier(Modifier::BOLD),
            tool: plain.fg(Color::Cyan),
            diff_add: plain.fg(Color::Green),
            diff_del: plain.fg(Color::Red),
            diff_hunk: plain.fg(Color::Blue),
        }
    }

    /// Maximum contrast: bright colours on black, bold emphasis.
    #[must_use]
    pub fn high_contrast() -> Self {
        let plain = Style::default().fg(Color::White).bg(Color::Black);
        let bold = plain.add_modifier(Modifier::BOLD);
        Self {
            id: ThemeId::HIGH_CONTRAST.into(),
            base: plain,
            dim: plain,
            accent: bold.fg(Color::LightYellow),
            ok: bold.fg(Color::LightGreen),
            warn: bold.fg(Color::LightYellow),
            error: bold.fg(Color::LightRed),
            selection: Style::default()
                .fg(Color::Black)
                .bg(Color::White)
                .add_modifier(Modifier::BOLD),
            focus: bold.fg(Color::LightYellow),
            border: plain,
            user: bold.fg(Color::LightCyan),
            assistant: bold,
            tool: bold.fg(Color::LightYellow),
            diff_add: bold.fg(Color::LightGreen),
            diff_del: bold.fg(Color::LightRed),
            diff_hunk: bold.fg(Color::LightCyan),
        }
    }

    /// No colours at all (attributes only): `NO_COLOR` and dumb terminals.
    #[must_use]
    pub fn monochrome() -> Self {
        let plain = Style::default();
        let bold = plain.add_modifier(Modifier::BOLD);
        Self {
            id: ThemeId::MONOCHROME.into(),
            base: plain,
            dim: plain.add_modifier(Modifier::DIM),
            accent: bold,
            ok: plain,
            warn: bold,
            error: bold.add_modifier(Modifier::UNDERLINED),
            selection: plain.add_modifier(Modifier::REVERSED),
            focus: bold,
            border: plain,
            user: bold,
            assistant: bold,
            tool: plain,
            diff_add: plain,
            diff_del: plain.add_modifier(Modifier::DIM),
            diff_hunk: bold,
        }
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
    };

    /// Picks the flavour for a terminal.
    #[must_use]
    pub const fn for_unicode(unicode: bool) -> Self {
        if unicode { Self::UNICODE } else { Self::ASCII }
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
        let all = [
            g.pointer,
            g.bullet,
            g.ellipsis,
            g.separator,
            g.branch,
            g.up,
            g.down,
            g.border.top_left,
            g.border.horizontal_top,
            g.border.vertical_left,
        ];
        assert!(all.iter().chain(g.spinner).all(|s| s.is_ascii()));
        assert_eq!(Glyphs::for_unicode(false), Glyphs::ASCII);
        assert_eq!(Glyphs::for_unicode(true), Glyphs::UNICODE);
    }
}
