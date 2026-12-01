//! Registry assembly and configuration tests.

#![allow(clippy::unwrap_used)]

use crossterm::event::KeyCode;

use super::{Registries, TuiConfig};
use crate::commands::keybindings::{KeyChord, KeyScope, KeybindingOverride};
use crate::themes::ThemeSpec;

fn binding(scope: &str, chord: &str, command: &str) -> KeybindingOverride {
    KeybindingOverride {
        scope: scope.to_owned(),
        chord: chord.to_owned(),
        command: command.to_owned(),
    }
}

#[test]
fn builtin_registries_are_consistent() {
    let registries = Registries::builtin();
    assert!(registries.problems.is_empty(), "{:?}", registries.problems);
    assert!(registries.keys.conflicts().is_empty());
    // Every binding points at a registered command.
    for binding in registries.keys.bindings() {
        assert!(
            registries.commands.get(&binding.command).is_some(),
            "{binding:?}"
        );
    }
    // Every route has a screen and one screen is primary.
    for route in registries.navigation.routes() {
        assert!(registries.screens.get(&route.id).is_some(), "{}", route.id);
    }
    assert!(registries.screens.primary().is_some());
    assert_eq!(registries.themes.ids().len(), 4);
}

#[test]
fn valid_configuration_is_applied() {
    let mut registries = Registries::builtin();
    let config = TuiConfig {
        theme: Some("solar".to_owned()),
        custom_themes: vec![ThemeSpec {
            id: "solar".to_owned(),
            base: Some("light".to_owned()),
            tokens: [("accent".to_owned(), "fg=yellow bold".to_owned())].into(),
        }],
        keybindings: vec![
            binding("component:composer", "enter", "composer.newline"),
            binding("global", "ctrl+s", "none"),
            binding("screen:sessions", "f5", "app.refresh"),
        ],
        default_screen: Some("sessions".to_owned()),
        toast_secs: Some(10),
        refresh_secs: Some(30),
        ..TuiConfig::default()
    };
    let applied = registries.apply_config(&config);
    assert!(applied.issues.is_empty(), "{:?}", applied.issues);
    assert_eq!(applied.theme, Some("solar".into()));
    assert_eq!(applied.default_screen, Some("sessions".into()));
    assert_eq!(
        (applied.toast_secs, applied.refresh_secs),
        (Some(10), Some(30))
    );
    let composer = [KeyScope::component("composer")];
    assert_eq!(
        registries
            .keys
            .lookup(&composer, KeyChord::plain(KeyCode::Enter))
            .map(|c| c.0.as_str()),
        Some("composer.newline"),
        "the user override wins"
    );
    assert_eq!(
        registries
            .keys
            .lookup(&[KeyScope::Global], KeyChord::ctrl(KeyCode::Char('s'))),
        None
    );
    assert_eq!(
        registries.keys.conflicts().len(),
        1,
        "the override is recorded for the help screen"
    );
}

#[test]
fn invalid_configuration_yields_actionable_issues_and_safe_defaults() {
    let mut registries = Registries::builtin();
    let before = registries.keys.bindings().len();
    let config = TuiConfig {
        theme: Some("neon".to_owned()),
        custom_themes: vec![ThemeSpec {
            id: "broken".to_owned(),
            base: None,
            tokens: [("accent".to_owned(), "fg=nope".to_owned())].into(),
        }],
        keybindings: vec![
            binding("everywhere", "enter", "composer.submit"),
            binding("global", "hyper+x", "app.exit"),
            binding("global", "f7", "does.not.exist"),
        ],
        default_screen: Some("nowhere".to_owned()),
        toast_secs: Some(0),
        refresh_secs: Some(999_999),
        extensions: [("ghost".to_owned(), serde_json::json!({}))].into(),
        ..TuiConfig::default()
    };
    let applied = registries.apply_config(&config);
    let fields: Vec<&str> = applied.issues.iter().map(|i| i.field.as_str()).collect();
    assert_eq!(
        fields,
        [
            "custom_themes[0]",
            "theme",
            "keybindings[0].scope",
            "keybindings[1].chord",
            "keybindings[2].command",
            "default_screen",
            "toast_secs",
            "refresh_secs",
            "extensions.ghost",
        ]
    );
    let text = applied
        .issues
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("unknown theme `neon` (available: dark, light, high-contrast, monochrome)"),
        "{text}"
    );
    assert!(
        text.contains("`hyper+x` is not a key such as ctrl+enter or f2"),
        "{text}"
    );
    assert!(text.contains("0 is outside 1..=60 seconds"), "{text}");
    assert_eq!((applied.theme, applied.default_screen), (None, None));
    assert_eq!((applied.toast_secs, applied.refresh_secs), (None, None));
    assert_eq!(
        registries.keys.bindings().len(),
        before,
        "nothing invalid was applied"
    );
    assert_eq!(registries.themes.ids().len(), 4);
}
