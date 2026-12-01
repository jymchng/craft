//! Parser tests for the `/tmux` slash command.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

#[test]
fn every_documented_command_parses() {
    let samples = [
        ("status", ""),
        ("sessions", "--here"),
        ("windows", "$1"),
        ("panes", "@2"),
        ("new", "logs"),
        ("attach", ""),
        ("split", "v %3 -- htop -d 5"),
        ("run", "--name build cargo test"),
        ("send", "%3 --enter echo hi"),
        ("capture", "%3 200"),
        ("close", "%3"),
        ("config", "apply"),
    ];
    assert_eq!(samples.len(), command_specs().len());
    for (spec, (name, args)) in command_specs().iter().zip(samples) {
        assert_eq!(spec.name, name, "samples follow the spec order");
        let line = format!("{name} {args}");
        let command = parse_command(&line).unwrap_or_else(|e| panic!("{line:?}: {e}"));
        assert_eq!(command.is_destructive(), spec.destructive, "{line}");
        assert!(!spec.summary.is_empty());
    }
    assert_eq!(parse_command("").unwrap(), TmuxCommand::Status);
    assert_eq!(parse_command("   ").unwrap(), TmuxCommand::Status);
}

#[test]
fn commands_parse_into_typed_values() {
    assert_eq!(
        parse_command("windows --here $4").unwrap(),
        TmuxCommand::Windows(ServerScope::Current, Some(SessionId::new(4)))
    );
    assert_eq!(
        parse_command("split").unwrap(),
        TmuxCommand::Split {
            scope: ServerScope::Auto,
            target: None,
            direction: SplitDirection::Horizontal,
            command: PaneCommand::DefaultShell,
        }
    );
    assert_eq!(
        parse_command("split --here v %7 -- tail -f \"my log.txt\" 'a;'").unwrap(),
        TmuxCommand::Split {
            scope: ServerScope::Current,
            target: Some(PaneId::new(7)),
            direction: SplitDirection::Vertical,
            command: PaneCommand::program(["tail", "-f", "my log.txt", "a;"]),
        }
    );
    assert_eq!(
        parse_command("run -- make -j4").unwrap(),
        TmuxCommand::Run {
            command: PaneCommand::program(["make", "-j4"]),
            name: None,
        }
    );
    // Text to send is taken verbatim, including quotes and spacing.
    assert_eq!(
        parse_command("send %2 echo  \"a  b\" ; ls ").unwrap(),
        TmuxCommand::Send {
            scope: ServerScope::Auto,
            pane: PaneId::new(2),
            input: SendInput::Text(SendText {
                text: "echo  \"a  b\" ; ls".into(),
                line_breaks: LineBreaks::Reject,
                submit: false,
            }),
        }
    );
    assert_eq!(
        parse_command("send %2 --enter").unwrap(),
        TmuxCommand::Send {
            scope: ServerScope::Auto,
            pane: PaneId::new(2),
            input: SendInput::Keys(vec![Key::Enter]),
        }
    );
    assert_eq!(
        parse_command("send %2 --keys C-c Enter").unwrap(),
        TmuxCommand::Send {
            scope: ServerScope::Auto,
            pane: PaneId::new(2),
            input: SendInput::Keys(vec![Key::Ctrl('c'), Key::Enter]),
        }
    );
    assert_eq!(
        parse_command("close workspace").unwrap(),
        TmuxCommand::Close {
            scope: ServerScope::Managed,
            target: CloseTarget::Workspace,
        }
    );
    assert_eq!(
        parse_command("close --here @5").unwrap(),
        TmuxCommand::Close {
            scope: ServerScope::Current,
            target: CloseTarget::Object(WindowId::new(5).into()),
        }
    );
    assert_eq!(parse_command("config").unwrap(), TmuxCommand::ConfigPlan);
    assert_eq!(
        parse_command("config revert").unwrap(),
        TmuxCommand::ConfigRevert
    );
}

#[test]
fn names_and_malformed_arguments_are_never_targets() {
    for bad in [
        "bogus",
        "status extra",
        "windows main",
        "windows $1 $2",
        "panes 2",
        "new #{pid}",
        "split sideways",
        "split --",
        "split %x",
        "run",
        "run --name x",
        "send",
        "send main hello",
        "send %1",
        "send %1 --keys",
        "send %1 --keys NotAKey",
        "send %1 --keys 'C-c; kill-server'",
        "capture",
        "capture %1 many",
        "capture main",
        "close",
        "close main",
        "close =main",
        "close %1 %2",
        "close '$1; kill-server'",
        "config destroy",
        "split 'unterminated",
    ] {
        let result = parse_command(bad);
        assert!(result.is_err(), "{bad:?} parsed as {result:?}");
        let message = result.unwrap_err();
        assert!(!message.is_empty());
        assert!(!message.chars().any(char::is_control), "{message:?}");
    }
}
