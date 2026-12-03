//! The command registry (PRD 06 §8, PRD 07 §6.7).
//!
//! A command is a named, described, optionally slash-addressable unit of
//! behaviour. Its handler is a pure function from a [`CommandContext`] to
//! typed [`TuiAction`]s: commands never touch screens or the client, they
//! only say what should happen. Keybindings ([`keybindings`]) and slash
//! commands typed into the composer both resolve through this one registry,
//! and so will the command palette of the interactive phase
//! ([`CommandRegistry::search`] already provides its fuzzy matching).
//!
//! Each command defines: id, title, description, argument synopsis,
//! completion, execution handler and availability condition. Unknown or
//! unavailable commands produce helpful [`CommandError`]s.

pub mod builtin;
pub mod controls;
pub mod keybindings;
pub mod permissions;
pub mod subagents;
#[cfg(test)]
mod tests;

use std::fmt;
use std::sync::Arc;

use crate::actions::TuiAction;
use crate::state::AppState;

/// Unique identifier of a command (`"session.interrupt"`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CommandId(pub String);

impl From<&str> for CommandId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl fmt::Display for CommandId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Grouping for help and the palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandCategory {
    /// Moving between screens.
    Navigation,
    /// Session lifecycle.
    Session,
    /// Conversation and composer.
    Conversation,
    /// Approvals.
    Approval,
    /// Themes and presentation.
    Appearance,
    /// Application-level commands.
    System,
    /// Low-level interface commands that only exist to be bound to keys.
    Interface,
    /// Provided by an extension.
    Extension,
}

impl CommandCategory {
    /// Display name.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Navigation => "Navigation",
            Self::Session => "Session",
            Self::Conversation => "Conversation",
            Self::Approval => "Approvals",
            Self::Appearance => "Appearance",
            Self::System => "System",
            Self::Interface => "Interface",
            Self::Extension => "Extensions",
        }
    }
}

/// What a command handler may look at.
#[derive(Debug, Clone, Copy)]
pub struct CommandContext<'a> {
    /// The whole state, read-only.
    pub state: &'a AppState,
    /// Arguments typed after the slash command name (trimmed; empty when the
    /// command was triggered by a key).
    pub args: &'a str,
}

/// Execution handler: returns the actions to dispatch, or a message for the
/// user when the arguments are invalid.
pub type CommandHandler =
    Arc<dyn Fn(&CommandContext<'_>) -> Result<Vec<TuiAction>, String> + Send + Sync>;
/// Availability condition: `Err(reason)` hides or refuses the command.
pub type Availability = Arc<dyn Fn(&AppState) -> Result<(), String> + Send + Sync>;
/// Argument completion: candidates for the argument text typed so far.
pub type Completer = Arc<dyn Fn(&AppState, &str) -> Vec<String> + Send + Sync>;

/// A registered command.
#[derive(Clone)]
pub struct CommandDefinition {
    /// Unique id.
    pub id: CommandId,
    /// Short title.
    pub title: String,
    /// One-line description.
    pub description: String,
    /// Grouping.
    pub category: CommandCategory,
    /// Slash name (without the slash), if the command can be typed.
    pub slash: Option<String>,
    /// Additional slash names.
    pub aliases: Vec<String>,
    /// Argument synopsis, for example `"<foreground|background>"`.
    pub arguments: String,
    /// The name is reserved by the product spec but its behaviour arrives in
    /// a later phase; executing it explains that.
    pub reserved: bool,
    /// Id of the extension that provides the command, if any.
    pub extension: Option<String>,
    /// The Craft capability this command waits for. Such a command is listed
    /// but can never run; this text says exactly what is missing.
    pub missing: Option<String>,
    available: Option<Availability>,
    completer: Option<Completer>,
    handler: CommandHandler,
}

impl fmt::Debug for CommandDefinition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandDefinition")
            .field("id", &self.id)
            .field("slash", &self.slash)
            .field("category", &self.category)
            .field("reserved", &self.reserved)
            .field("extension", &self.extension)
            .finish_non_exhaustive()
    }
}

impl CommandDefinition {
    /// A command with a handler.
    pub fn new(
        id: &str,
        title: &str,
        category: CommandCategory,
        handler: impl Fn(&CommandContext<'_>) -> Result<Vec<TuiAction>, String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            id: CommandId::from(id),
            title: title.to_owned(),
            description: String::new(),
            category,
            slash: None,
            aliases: Vec::new(),
            arguments: String::new(),
            reserved: false,
            extension: None,
            missing: None,
            available: None,
            completer: None,
            handler: Arc::new(handler),
        }
    }

    /// A command the product needs but Craft cannot do yet. It is listed
    /// everywhere (completion, palette, help) as unavailable, with `missing`
    /// naming the capability that has to exist first. It never pretends to
    /// work.
    #[must_use]
    pub fn unavailable(slash: &str, title: &str, description: &str, missing: &str) -> Self {
        let reason = format!("not available yet: Craft needs {missing}");
        let refusal = reason.clone();
        let mut command = Self::new(
            &format!("unavailable.{slash}"),
            title,
            CommandCategory::System,
            move |_| Err(refusal.clone()),
        )
        .slash(slash)
        .describe(description)
        .available(move |_| Err(reason.clone()));
        command.missing = Some(missing.to_owned());
        command
    }

    /// A command that always emits the same actions.
    pub fn simple(
        id: &str,
        title: &str,
        category: CommandCategory,
        actions: Vec<TuiAction>,
    ) -> Self {
        Self::new(id, title, category, move |_| Ok(actions.clone()))
    }

    /// A slash name reserved for a later phase.
    #[must_use]
    pub fn reserved(slash: &str, title: &str, phase: &'static str) -> Self {
        let name = slash.to_owned();
        let mut command = Self::new(
            &format!("reserved.{slash}"),
            title,
            CommandCategory::System,
            move |_| {
                Err(format!(
                    "/{name} is reserved; it arrives with the {phase} phase"
                ))
            },
        )
        .slash(slash);
        command.reserved = true;
        command
    }

    /// Sets the description.
    #[must_use]
    pub fn describe(mut self, description: &str) -> Self {
        self.description = description.to_owned();
        self
    }

    /// Makes the command typeable as `/name`.
    #[must_use]
    pub fn slash(mut self, name: &str) -> Self {
        self.slash = Some(name.to_owned());
        self
    }

    /// Adds another slash name.
    #[must_use]
    pub fn alias(mut self, name: &str) -> Self {
        self.aliases.push(name.to_owned());
        self
    }

    /// Sets the argument synopsis.
    #[must_use]
    pub fn args(mut self, synopsis: &str) -> Self {
        self.arguments = synopsis.to_owned();
        self
    }

    /// Sets the availability condition.
    #[must_use]
    pub fn available(
        mut self,
        condition: impl Fn(&AppState) -> Result<(), String> + Send + Sync + 'static,
    ) -> Self {
        self.available = Some(Arc::new(condition));
        self
    }

    /// Sets the argument completer.
    #[must_use]
    pub fn completer(
        mut self,
        completer: impl Fn(&AppState, &str) -> Vec<String> + Send + Sync + 'static,
    ) -> Self {
        self.completer = Some(Arc::new(completer));
        self
    }

    /// Whether the command can run in `state`.
    ///
    /// # Errors
    ///
    /// The reason it cannot.
    pub fn availability(&self, state: &AppState) -> Result<(), String> {
        self.available.as_ref().map_or(Ok(()), |check| check(state))
    }

    fn answers_to(&self, slash: &str) -> bool {
        self.slash.as_deref() == Some(slash) || self.aliases.iter().any(|a| a == slash)
    }
}

/// Why a command did not run.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommandError {
    /// The line does not start with `/`.
    #[error("not a command")]
    NotACommand,
    /// No such command; `suggestions` lists similar names.
    #[error("unknown command `{name}`{}", suggestion_text(.suggestions))]
    Unknown {
        /// What was typed or bound.
        name: String,
        /// Similar slash names.
        suggestions: Vec<String>,
    },
    /// The command exists but cannot run right now.
    #[error("{name}: {reason}")]
    Unavailable {
        /// Command name.
        name: String,
        /// Why.
        reason: String,
    },
    /// The handler rejected the arguments.
    #[error("{name}: {reason}")]
    Invalid {
        /// Command name.
        name: String,
        /// Why, including the expected usage.
        reason: String,
    },
}

fn suggestion_text(suggestions: &[String]) -> String {
    if suggestions.is_empty() {
        " (try /help)".to_owned()
    } else {
        format!(" (did you mean {}?)", suggestions.join(", "))
    }
}

/// Why a command could not be registered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommandRegistrationError {
    /// The id is taken.
    #[error("command `{0}` is already registered")]
    DuplicateId(CommandId),
    /// The slash name (or an alias) is taken.
    #[error("slash command `/{0}` is already registered")]
    DuplicateSlash(String),
    /// A slash name is empty or not lowercase alphanumeric.
    #[error("`{0}` is not a valid slash command name")]
    InvalidSlash(String),
}

/// A command found by [`CommandRegistry::search`].
#[derive(Debug, Clone)]
pub struct CommandMatch<'a> {
    /// The command.
    pub command: &'a CommandDefinition,
    /// Match quality (higher is better).
    pub score: i32,
    /// Why it cannot run right now, if so.
    pub unavailable: Option<String>,
}

/// True when `line` should be treated as a slash command rather than a
/// message: a single line starting with `/` followed by a letter.
#[must_use]
pub fn is_command_line(line: &str) -> bool {
    let mut chars = line.chars();
    chars.next() == Some('/')
        && chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && !line.contains('\n')
}

/// Fuzzy subsequence score of `query` in `text` (case-insensitive). `None`
/// when `query` is not a subsequence. Prefix and contiguous matches score
/// higher; an empty query matches everything with score 0.
#[must_use]
pub fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    let text: Vec<char> = text.to_lowercase().chars().collect();
    let mut score = 0i32;
    let mut position = 0usize;
    let mut previous: Option<usize> = None;
    for needle in query.to_lowercase().chars().filter(|c| !c.is_whitespace()) {
        let found = text[position..].iter().position(|c| *c == needle)? + position;
        score += 10;
        if found == 0 {
            score += 15;
        }
        if previous.is_some_and(|p| p + 1 == found) {
            score += 8;
        }
        if found > 0 && !text[found - 1].is_alphanumeric() {
            score += 5;
        }
        score -= i32::try_from(found - position).unwrap_or(i32::MAX).min(5);
        previous = Some(found);
        position = found + 1;
    }
    // An exact match beats every partial one.
    let needle: Vec<char> = query
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if !needle.is_empty() && needle == text {
        score += 30;
    }
    Some(score)
}

/// Every command of this TUI instance.
#[derive(Debug, Clone, Default)]
pub struct CommandRegistry {
    commands: Vec<CommandDefinition>,
}

impl CommandRegistry {
    /// Registers a command.
    ///
    /// # Errors
    ///
    /// [`CommandRegistrationError`] when the id or a slash name is taken or
    /// invalid; the registry is unchanged.
    pub fn register(&mut self, command: CommandDefinition) -> Result<(), CommandRegistrationError> {
        if self.get(&command.id).is_some() {
            return Err(CommandRegistrationError::DuplicateId(command.id));
        }
        for name in command.slash.iter().chain(&command.aliases) {
            let valid = !name.is_empty()
                && name.starts_with(|c: char| c.is_ascii_lowercase())
                && name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
            if !valid {
                return Err(CommandRegistrationError::InvalidSlash(name.clone()));
            }
            if self.by_slash(name).is_some() {
                return Err(CommandRegistrationError::DuplicateSlash(name.clone()));
            }
        }
        self.commands.push(command);
        Ok(())
    }

    /// A command by id.
    #[must_use]
    pub fn get(&self, id: &CommandId) -> Option<&CommandDefinition> {
        self.commands.iter().find(|c| &c.id == id)
    }

    /// A command by slash name or alias (without the slash).
    #[must_use]
    pub fn by_slash(&self, name: &str) -> Option<&CommandDefinition> {
        self.commands.iter().find(|c| c.answers_to(name))
    }

    /// Every command, in registration order.
    #[must_use]
    pub fn commands(&self) -> &[CommandDefinition] {
        &self.commands
    }

    /// Runs a command by id (as a keybinding does).
    ///
    /// # Errors
    ///
    /// [`CommandError`] when the command is unknown, unavailable or rejects
    /// the arguments.
    pub fn run(
        &self,
        id: &CommandId,
        state: &AppState,
        args: &str,
    ) -> Result<Vec<TuiAction>, CommandError> {
        let command = self.get(id).ok_or_else(|| CommandError::Unknown {
            name: id.to_string(),
            suggestions: Vec::new(),
        })?;
        Self::execute(command, id.to_string(), state, args)
    }

    /// Parses and runs a slash command line such as `/mode background`.
    ///
    /// # Errors
    ///
    /// [`CommandError`]; unknown names come with suggestions.
    pub fn run_slash(&self, line: &str, state: &AppState) -> Result<Vec<TuiAction>, CommandError> {
        let body = line
            .trim()
            .strip_prefix('/')
            .ok_or(CommandError::NotACommand)?;
        let (name, args) = match body.split_once(char::is_whitespace) {
            Some((name, args)) => (name, args.trim()),
            None => (body, ""),
        };
        let name = name.to_ascii_lowercase();
        let command = self.by_slash(&name).ok_or_else(|| CommandError::Unknown {
            name: format!("/{name}"),
            suggestions: self.suggest(&name),
        })?;
        Self::execute(command, format!("/{name}"), state, args)
    }

    fn execute(
        command: &CommandDefinition,
        name: String,
        state: &AppState,
        args: &str,
    ) -> Result<Vec<TuiAction>, CommandError> {
        if let Err(reason) = command.availability(state) {
            return Err(CommandError::Unavailable { name, reason });
        }
        (command.handler)(&CommandContext { state, args }).map_err(|reason| {
            if command.reserved {
                CommandError::Unavailable { name, reason }
            } else {
                let usage = if command.arguments.is_empty() {
                    reason
                } else {
                    format!("{reason} (usage: {name} {})", command.arguments)
                };
                CommandError::Invalid {
                    name,
                    reason: usage,
                }
            }
        })
    }

    fn suggest(&self, name: &str) -> Vec<String> {
        let mut scored: Vec<(i32, String)> = self
            .slash_names()
            .into_iter()
            .filter_map(|candidate| {
                let score = fuzzy_score(name, &candidate)
                    .or_else(|| fuzzy_score(&candidate, name))
                    .or_else(|| {
                        let prefix: String = name.chars().take(2).collect();
                        (prefix.len() == 2 && candidate.starts_with(&prefix)).then_some(1)
                    })?;
                Some((score, format!("/{candidate}")))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored.into_iter().take(3).map(|(_, name)| name).collect()
    }

    /// Primary slash names (no aliases), in registration order.
    #[must_use]
    pub fn slash_names(&self) -> Vec<String> {
        self.commands
            .iter()
            .filter_map(|c| c.slash.clone())
            .collect()
    }

    /// Completion candidates for a composer line that starts with `/`.
    ///
    /// While the name is being typed the candidates are command names (with
    /// the slash); after the first space they come from the command's
    /// argument completer and are full replacement lines.
    #[must_use]
    pub fn complete(&self, state: &AppState, line: &str) -> Vec<String> {
        let Some(body) = line.strip_prefix('/') else {
            return Vec::new();
        };
        match body.split_once(char::is_whitespace) {
            None => {
                let body = body.to_ascii_lowercase();
                self.slash_names()
                    .into_iter()
                    .filter(|name| name.starts_with(&body))
                    .map(|name| format!("/{name}"))
                    .collect()
            }
            Some((name, typed)) => {
                let typed = typed.trim_start();
                self.by_slash(&name.to_ascii_lowercase())
                    .and_then(|command| command.completer.as_ref())
                    .map(|completer| completer(state, typed))
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|candidate| candidate.starts_with(typed))
                    .map(|candidate| format!("/{name} {candidate}"))
                    .collect()
            }
        }
    }

    /// The text a Tab press should put into the composer: the single
    /// candidate (plus a space for a command name), or the longest common
    /// prefix of several when that extends what was typed.
    #[must_use]
    pub fn complete_line(&self, state: &AppState, line: &str) -> Option<String> {
        let candidates = self.complete(state, line);
        let first = candidates.first()?;
        if candidates.len() == 1 {
            return Some(format!("{first} "));
        }
        let mut common = first.len();
        for candidate in &candidates[1..] {
            common = first
                .bytes()
                .zip(candidate.bytes())
                .take(common)
                .take_while(|(a, b)| a == b)
                .count();
        }
        (common > line.len() && first.is_char_boundary(common)).then(|| first[..common].to_owned())
    }

    /// Fuzzy search over titles, slash names and descriptions, best first.
    /// Interface-only commands are skipped; unavailable ones are returned
    /// with the reason so a palette can show them disabled.
    #[must_use]
    pub fn search(&self, state: &AppState, query: &str) -> Vec<CommandMatch<'_>> {
        let mut matches: Vec<CommandMatch<'_>> = self
            .commands
            .iter()
            .filter(|c| c.category != CommandCategory::Interface)
            .filter_map(|command| {
                let title = fuzzy_score(query, &command.title);
                let slash = command
                    .slash
                    .as_ref()
                    .and_then(|name| fuzzy_score(query, name))
                    .map(|score| score + 5);
                let description = fuzzy_score(query, &command.description).map(|s| s / 2);
                let score = [title, slash, description].into_iter().flatten().max()?;
                Some(CommandMatch {
                    command,
                    score,
                    unavailable: command.availability(state).err(),
                })
            })
            .collect();
        matches.sort_by(|a, b| {
            a.unavailable
                .is_some()
                .cmp(&b.unavailable.is_some())
                .then_with(|| b.score.cmp(&a.score))
                .then_with(|| a.command.title.cmp(&b.command.title))
        });
        matches
    }
}
