//! Command registry tests.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use proptest::prelude::*;

use super::*;
use crate::actions::{NavAction, SystemAction};
use crate::app::Registries;
use crate::testing::fixtures::Harness;

fn registry() -> CommandRegistry {
    Registries::builtin().commands
}

#[test]
fn registration_rejects_duplicates_and_bad_slash_names() {
    let mut registry = registry();
    let noop = |id: &str| CommandDefinition::simple(id, "X", CommandCategory::System, Vec::new());
    assert_eq!(
        registry.register(noop("app.exit")),
        Err(CommandRegistrationError::DuplicateId("app.exit".into()))
    );
    assert_eq!(
        registry.register(noop("x.help").slash("help")),
        Err(CommandRegistrationError::DuplicateSlash("help".into()))
    );
    assert_eq!(
        registry.register(noop("x.alias").slash("fresh").alias("quit")),
        Err(CommandRegistrationError::DuplicateSlash("quit".into()))
    );
    for bad in ["", "Has Space", "UPPER", "1st", "sl/ash"] {
        assert_eq!(
            registry.register(noop("x.bad").slash(bad)),
            Err(CommandRegistrationError::InvalidSlash(bad.into())),
            "{bad:?}"
        );
    }
    assert!(registry.register(noop("x.ok").slash("do-it2")).is_ok());
    assert!(registry.by_slash("do-it2").is_some());
}

#[test]
fn slash_lines_run_with_arguments_aliases_and_case_folding() {
    let h = Harness::new();
    let registry = &h.registries.commands;
    let actions = registry.run_slash("  /EXIT  ", &h.state).unwrap();
    assert_eq!(actions, [TuiAction::System(SystemAction::Quit)]);
    assert_eq!(registry.run_slash("/q", &h.state).unwrap(), actions);
    assert_eq!(
        registry.run_slash("exit", &h.state),
        Err(CommandError::NotACommand)
    );
    let theme = registry.run_slash("/theme   light ", &h.state).unwrap();
    assert_eq!(
        theme,
        [TuiAction::Ui(crate::actions::UiAction::SetTheme(
            "light".into()
        ))]
    );
    assert_eq!(
        registry.run(&"nav.back".into(), &h.state, "").unwrap(),
        [TuiAction::Navigation(NavAction::Back)]
    );
}

#[test]
fn errors_are_helpful() {
    let h = Harness::new();
    let registry = &h.registries.commands;
    let unknown = registry.run_slash("/sesions", &h.state).unwrap_err();
    assert_eq!(
        unknown.to_string(),
        "unknown command `/sesions` (did you mean /sessions?)"
    );
    let nonsense = registry.run_slash("/zzzzqq", &h.state).unwrap_err();
    assert_eq!(
        nonsense.to_string(),
        "unknown command `/zzzzqq` (try /help)"
    );
    let unavailable = registry.run_slash("/steer go", &h.state).unwrap_err();
    assert_eq!(
        unavailable.to_string(),
        "/steer: open a session first (/sessions)"
    );
    let mut reserving = registry.clone();
    reserving
        .register(super::CommandDefinition::unavailable(
            "teleport",
            "Teleport",
            "move the session elsewhere",
            "a session transfer between daemons",
        ))
        .unwrap();
    let reserved = reserving.run_slash("/teleport", &h.state).unwrap_err();
    assert!(matches!(reserved, CommandError::Unavailable { .. }));
    assert!(
        reserved
            .to_string()
            .contains("not available yet: Craft needs a session transfer"),
        "{reserved}"
    );
    assert!(registry.by_slash("tmux").is_none(), "tmux is out of scope");
    let invalid = registry
        .run_slash("/resume not-an-id", &h.state)
        .unwrap_err();
    assert!(
        invalid.to_string().contains("usage: /resume [session id]"),
        "{invalid}"
    );
    assert!(matches!(
        registry.run(&"no.such".into(), &h.state, ""),
        Err(CommandError::Unknown { .. })
    ));
}

#[test]
fn command_lines_are_single_lines_starting_with_a_letter() {
    assert!(is_command_line("/help"));
    assert!(is_command_line("/fork a b"));
    assert!(!is_command_line("/ not a command"));
    assert!(!is_command_line("/usr/bin\nis a path"));
    assert!(!is_command_line("hello /help"));
    assert!(!is_command_line("/"));
    assert!(!is_command_line("//comment"));
}

#[test]
fn completion_of_names_and_arguments() {
    let h = Harness::new();
    let registry = &h.registries.commands;
    assert_eq!(registry.complete(&h.state, "/he"), ["/help"]);
    assert_eq!(registry.complete(&h.state, "/th"), ["/theme"]);
    assert!(registry.complete(&h.state, "he").is_empty());
    assert_eq!(
        registry.complete(&h.state, "/").len(),
        registry.slash_names().len()
    );
    assert_eq!(
        registry.complete(&h.state, "/theme hi"),
        ["/theme high-contrast"]
    );
    assert_eq!(registry.complete(&h.state, "/mode ").len(), 2);
    assert!(
        registry.complete(&h.state, "/help x").is_empty(),
        "no completer: nothing offered"
    );
    assert_eq!(
        registry.complete_line(&h.state, "/he").as_deref(),
        Some("/help ")
    );
    assert_eq!(registry.complete_line(&h.state, "/re").as_deref(), None);
    assert_eq!(
        registry.complete_line(&h.state, "/res").as_deref(),
        Some("/resume ")
    );
    assert_eq!(registry.complete_line(&h.state, "/zzz"), None);
    assert_eq!(
        registry.complete_line(&h.state, "/theme m").as_deref(),
        Some("/theme monochrome ")
    );
}

#[test]
fn fuzzy_scoring_prefers_prefixes_and_contiguous_matches() {
    assert_eq!(fuzzy_score("", "anything"), Some(0));
    assert_eq!(fuzzy_score("xyz", "sessions"), None);
    let prefix = fuzzy_score("ses", "sessions").unwrap();
    let scattered = fuzzy_score("ses", "syntax errors").unwrap();
    assert!(prefix > scattered, "{prefix} > {scattered}");
    assert!(
        fuzzy_score("NEW", "New session").is_some(),
        "case-insensitive"
    );
    assert!(fuzzy_score("ns", "New session").unwrap() > fuzzy_score("ns", "transcripts").unwrap());
}

#[test]
fn search_is_fuzzy_context_aware_and_skips_interface_commands() {
    let mut h = Harness::new();
    let registry = h.registries.commands.clone();
    let titles = |matches: &[CommandMatch<'_>]| -> Vec<String> {
        matches.iter().map(|m| m.command.title.clone()).collect()
    };
    let all = registry.search(&h.state, "");
    assert!(
        all.iter()
            .all(|m| m.command.category != CommandCategory::Interface)
    );
    let sessions = registry.search(&h.state, "sess");
    assert_eq!(titles(&sessions)[0], "Browse sessions");
    // Without a session, session commands are listed last, with the reason.
    let interrupt = registry.search(&h.state, "interrupt");
    assert_eq!(
        interrupt[0].unavailable.as_deref(),
        Some("open a session first (/sessions)")
    );
    let unavailable_first = all.iter().position(|m| m.unavailable.is_some()).unwrap();
    assert!(
        all[unavailable_first..]
            .iter()
            .all(|m| m.unavailable.is_some())
    );
    h.open_default();
    let interrupt = registry.search(&h.state, "interrupt");
    assert!(interrupt[0].unavailable.is_none());
    assert!(registry.search(&h.state, "qqqqzz").is_empty());
}

proptest! {
    #[test]
    fn slash_parsing_and_completion_never_panic(line in "\\PC{0,60}") {
        let h = Harness::new();
        let registry = &h.registries.commands;
        let _ = registry.run_slash(&line, &h.state);
        let _ = registry.complete(&h.state, &line);
        let _ = registry.complete_line(&h.state, &line);
        let _ = registry.search(&h.state, &line);
        let _ = is_command_line(&line);
    }

    #[test]
    fn every_completion_resolves_to_a_command(prefix in "/[a-z]{0,3}") {
        let h = Harness::new();
        let registry = &h.registries.commands;
        for candidate in registry.complete(&h.state, &prefix) {
            prop_assert!(registry.by_slash(candidate.trim_start_matches('/')).is_some(), "{}", candidate);
        }
    }
}
