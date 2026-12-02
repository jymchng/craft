//! The key and command tables of the documentation are generated from the
//! live registries, so they cannot drift from the code.
//!
//! `docs/tui/keybindings.md` and `docs/tui/design.md` contain blocks between
//! `<!-- generated:NAME -->` and `<!-- /generated:NAME -->`. This test
//! rebuilds each block from `Registries::builtin()` and fails when the file
//! differs. Run with `UPDATE_DOCS=1` to rewrite the blocks.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use craft_tui::animation::AnimationSpecs;
use craft_tui::app::Registries;
use craft_tui::commands::CommandCategory;
use craft_tui::components::editor::EDITING_KEYS;
use craft_tui::layouts::status::DEFAULT_SEGMENTS;

fn docs() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/tui")
}

fn escape(text: &str) -> String {
    text.replace('|', "\\|")
}

fn keybindings(registries: &Registries) -> String {
    let mut out = String::from("| Scope | Key | Command | What it does |\n|---|---|---|---|\n");
    for scope in registries.keys.scopes() {
        for binding in registries.keys.in_scope(&scope) {
            let title = registries
                .commands
                .get(&binding.command)
                .map(|command| command.title.clone())
                .unwrap_or_default();
            out.push_str(&format!(
                "| {scope} | {} | `{}` | {} |\n",
                escape(&binding.chord.to_string()),
                binding.command,
                escape(&title)
            ));
        }
    }
    out
}

fn editing_keys() -> String {
    let mut out = String::from("| Keys | Effect |\n|---|---|\n");
    for (keys, effect) in EDITING_KEYS {
        out.push_str(&format!("| {} | {} |\n", escape(keys), escape(effect)));
    }
    out
}

fn commands(registries: &Registries) -> String {
    let mut out = String::from("| Command | What it does | Availability |\n|---|---|---|\n");
    for command in registries.commands.commands() {
        let Some(slash) = &command.slash else {
            continue;
        };
        if command.category == CommandCategory::Interface {
            continue;
        }
        let mut usage = format!("/{slash}");
        if !command.arguments.is_empty() {
            usage.push(' ');
            usage.push_str(&command.arguments);
        }
        for alias in &command.aliases {
            usage.push_str(&format!(", /{alias}"));
        }
        let description = if command.description.is_empty() {
            &command.title
        } else {
            &command.description
        };
        let availability = match (&command.missing, command.reserved) {
            (Some(missing), _) => format!("**not available**: Craft needs {missing}"),
            (None, true) => "reserved".to_owned(),
            (None, false) => "available".to_owned(),
        };
        out.push_str(&format!(
            "| `{}` | {} | {} |\n",
            escape(&usage),
            escape(description),
            escape(&availability)
        ));
    }
    out
}

fn status_segments() -> String {
    let mut out = String::from("| Order | Segment id |\n|---|---|\n");
    for (index, segment) in DEFAULT_SEGMENTS.iter().enumerate() {
        out.push_str(&format!("| {} | `{}` |\n", index + 1, segment.id()));
    }
    out
}

fn animation_specs() -> String {
    let s = AnimationSpecs::RESEARCH;
    let ms = |d: std::time::Duration| format!("{} ms", d.as_millis());
    let rows = [
        ("Animation tick", ms(s.tick)),
        ("Animation tick on a slow link", ms(s.slow_tick)),
        ("Paint cap (content redraw)", ms(s.paint_cap)),
        ("Unfocused freeze after", ms(s.unfocused_after)),
        (
            "Spinner frames (Unicode)",
            format!(
                "`{}` at {}",
                s.spinner.unicode.join(" "),
                ms(s.spinner.interval)
            ),
        ),
        (
            "Spinner frames (ASCII)",
            format!(
                "`{}` at {}",
                s.spinner.ascii.join(" "),
                ms(s.spinner.ascii_interval)
            ),
        ),
        ("Spinner while unfocused", ms(s.spinner.unfocused_interval)),
        (
            "Spinner, reduced motion",
            format!(
                "`{}` / `{}` static",
                s.spinner.reduced_unicode, s.spinner.reduced_ascii
            ),
        ),
        (
            "Agent hub row spinner",
            format!(
                "{} Unicode, {} ASCII, {} unfocused; at most {} rows",
                ms(s.hub_spinner.interval),
                ms(s.hub_spinner.ascii_interval),
                ms(s.hub_spinner.unfocused_interval),
                craft_tui::state::hub::MAX_ANIMATED_ROWS
            ),
        ),
        ("Sweep width", format!("{} cells", s.sweep.band)),
        (
            "Sweep speed, 24-bit colour",
            format!("{} per cell", ms(s.sweep.cell)),
        ),
        (
            "Sweep speed, 256 colours",
            format!("{} per cell", ms(s.sweep.cell_256)),
        ),
        ("Sweep period", ms(s.sweep.period)),
        (
            "Running marker blink",
            format!("{} / {}", ms(s.blink.half), ms(s.blink.half)),
        ),
        ("Completion flash, success", ms(s.flash.success)),
        ("Completion flash, failure", ms(s.flash.failure)),
        ("Notification, double-press hint", ms(s.toast.hint)),
        ("Notification, information", ms(s.toast.info)),
        ("Notification, warning", ms(s.toast.warning)),
        ("Notification, error", "until dismissed".to_owned()),
        (
            "Streaming caret",
            format!(
                "`{}` / `{}`, {} on / {} off",
                s.caret.unicode,
                s.caret.ascii,
                ms(s.caret.blink),
                ms(s.caret.blink)
            ),
        ),
        (
            "Counter easing",
            if s.counter.ease.is_zero() {
                "none".to_owned()
            } else {
                ms(s.counter.ease)
            },
        ),
    ];
    let mut out = String::from("| Parameter | Value |\n|---|---|\n");
    for (name, value) in rows {
        out.push_str(&format!("| {name} | {} |\n", escape(&value)));
    }
    out
}

fn sync(file: &str, blocks: &[(&str, String)]) {
    let path = docs().join(file);
    let original = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let mut text = original.clone();
    for (name, body) in blocks {
        let open = format!("<!-- generated:{name} -->");
        let close = format!("<!-- /generated:{name} -->");
        let start = text
            .find(&open)
            .unwrap_or_else(|| panic!("{file}: marker `{open}` is missing"))
            + open.len();
        let end = text
            .find(&close)
            .unwrap_or_else(|| panic!("{file}: marker `{close}` is missing"));
        text.replace_range(start..end, &format!("\n{body}"));
    }
    if text == original {
        return;
    }
    if std::env::var_os("UPDATE_DOCS").is_some() {
        std::fs::write(&path, text).unwrap();
    } else {
        panic!(
            "{file} is out of date with the registries; run \
             `UPDATE_DOCS=1 cargo test -p craft-tui --test docs`"
        );
    }
}

#[test]
fn documentation_tables_match_the_registries() {
    let registries = Registries::builtin();
    assert!(registries.problems.is_empty(), "{:?}", registries.problems);
    sync(
        "keybindings.md",
        &[
            ("keybindings", keybindings(&registries)),
            ("editing", editing_keys()),
        ],
    );
    sync(
        "design.md",
        &[
            ("commands", commands(&registries)),
            ("animation", animation_specs()),
        ],
    );
    sync("configuration.md", &[("segments", status_segments())]);
}
