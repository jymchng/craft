//! The command-line interface as a contract: every command parses, every
//! command and argument is documented, usage errors are errors, and the
//! completion scripts cover the tree.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use clap::{CommandFactory, Parser};
use craft_cli::Cli;
use craft_cli::cli::{
    Command, ConfigCommand, DaemonCommand, DiagnosticsCommand, PermissionCommand, SessionCommand,
    TurnCommand,
};

fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
    Cli::try_parse_from(std::iter::once("craft").chain(args.iter().copied()))
}

/// One valid invocation per command of the tree.
const VALID: &[&[&str]] = &[
    &[],
    &["version"],
    &["init"],
    &["init", "--dry-run"],
    &["doctor"],
    &["doctor", "--local", "--strict"],
    &["diagnostics"],
    &["diagnostics", "sessions"],
    &["diagnostics", "workers"],
    &["diagnostics", "database"],
    &["diagnostics", "events"],
    &["diagnostics", "processes"],
    &["diagnostics", "providers"],
    &["diagnostics", "mcp"],
    &["diagnostics", "session", "ses_1"],
    &["diagnostics", "export", "ses_1"],
    &[
        "diagnostics",
        "export",
        "ses_1",
        "--out",
        "bundle.json",
        "--format",
        "ndjson",
    ],
    &[
        "diagnostics",
        "export",
        "ses_1",
        "--include-raw",
        "--reason",
        "incident",
    ],
    &["daemon", "start"],
    &[
        "daemon",
        "start",
        "--foreground",
        "--daemon-bin",
        "/bin/d",
        "--wait-timeout",
        "5",
    ],
    &["daemon", "start", "--", "--verbose", "--port", "1"],
    &["daemon", "stop"],
    &["daemon", "stop", "--force", "--stop-timeout", "3"],
    &["daemon", "restart", "--force"],
    &["daemon", "status"],
    &["daemon", "logs"],
    &["daemon", "logs", "-f", "-n", "20"],
    &["daemon", "install", "--dry-run"],
    &["daemon", "uninstall"],
    &[
        "project",
        "create",
        "demo",
        "--description",
        "d",
        "--repository-url",
        "u",
    ],
    &["project", "list", "--limit", "5", "--cursor", "c"],
    &["project", "inspect", "prj_1"],
    &[
        "workspace",
        "create",
        "--project",
        "prj_1",
        "--name",
        "w",
        "--dir",
        "/w",
    ],
    &[
        "workspace",
        "create",
        "--project",
        "prj_1",
        "--name",
        "w",
        "--dir",
        "/w",
        "--kind",
        "git-worktree",
    ],
    &["workspace", "list", "--project", "prj_1"],
    &["workspace", "inspect", "wks_1"],
    &["session", "create"],
    &[
        "session",
        "create",
        "--title",
        "t",
        "--mode",
        "background",
        "--tag",
        "a",
        "--tag",
        "b",
    ],
    &[
        "session",
        "list",
        "--status",
        "running",
        "--status",
        "queued",
        "--archived",
    ],
    &["session", "inspect", "ses_1", "--events", "3"],
    &["session", "attach", "ses_1"],
    &[
        "session", "attach", "ses_1", "--follow", "--after", "10", "--type", "turn.*",
    ],
    &["session", "resume", "ses_1"],
    &[
        "session",
        "fork",
        "ses_1",
        "--turn",
        "trn_1",
        "--new-worktree",
    ],
    &["session", "archive", "ses_1"],
    &["session", "unarchive", "ses_1"],
    &["session", "interrupt", "ses_1", "--reason", "r"],
    &["session", "cancel", "ses_1"],
    &[
        "session",
        "terminate",
        "ses_1",
        "--force",
        "--stop-processes",
    ],
    &[
        "session",
        "transcript",
        "ses_1",
        "--latest",
        "--window",
        "5",
    ],
    &[
        "session",
        "events",
        "ses_1",
        "--type",
        "turn.started",
        "--oldest-first",
    ],
    &["session", "tree", "ses_1", "--max-depth", "2"],
    &["session", "send", "ses_1", "hello"],
    &[
        "session",
        "send",
        "ses_1",
        "--stdin",
        "--wait",
        "--wait-timeout",
        "10",
    ],
    &[
        "session",
        "send",
        "ses_1",
        "hello",
        "--idempotency-key",
        "k1",
        "--queue",
    ],
    &["turn", "start", "ses_1", "hello"],
    &["turn", "list", "ses_1", "--status", "running"],
    &["turn", "inspect", "trn_1"],
    &["turn", "interrupt", "trn_1"],
    &["turn", "cancel", "trn_1", "--reason", "r"],
    &["turn", "steer", "trn_1", "focus on tests"],
    &["agent", "list", "ses_1", "--recursive"],
    &["agent", "inspect", "dlg_1"],
    &["process", "list", "ses_1"],
    &["process", "inspect", "prc_1"],
    &[
        "process", "logs", "prc_1", "--follow", "--stream", "stderr", "--offset", "10",
    ],
    &["permission", "list"],
    &[
        "permission",
        "list",
        "--session",
        "ses_1",
        "--status",
        "approved",
    ],
    &["permission", "list", "--watch", "--interval", "1"],
    &[
        "permission",
        "approve",
        "apr_1",
        "--scope",
        "session",
        "--reason",
        "ok",
    ],
    &["permission", "reject", "apr_1", "--reason", "no"],
    &["provider", "list"],
    &["model", "list", "--provider", "anthropic"],
    &["config", "show", "--provenance"],
    &["config", "validate"],
    &["config", "migrate"],
    &["config", "migrate", "old.toml", "--write"],
    &["execution", "inspect", "exn_1"],
    &["execution", "trace", "exn_1", "--limit", "10"],
    &["replay", "create", "ses_1", "--execution", "exn_1"],
    &[
        "replay",
        "create",
        "ses_1",
        "--mode",
        "branch",
        "--checkpoint",
        "chk_1",
        "--label",
        "l",
    ],
    &["replay", "inspect", "rpl_1"],
    &[
        "replay",
        "compare",
        "exn_1",
        "rpl_1",
        "--max-divergences",
        "5",
    ],
    &["replay", "start", "rpl_1", "--confirm-side-effects"],
    &["replay", "cancel", "rpl_1", "--reason", "r"],
    &["completions", "bash"],
    &["agents"],
    &["memory", "list"],
    &[
        "memory",
        "list",
        "--project",
        "prj_1",
        "--scope",
        "user",
        "--scope",
        "project",
        "--type",
        "feedback",
        "--status",
        "any",
        "--limit",
        "5",
    ],
    &[
        "memory",
        "show",
        "deploy",
        "--session",
        "ses_1",
        "--history",
    ],
    &[
        "memory",
        "show",
        "mem_1",
        "--revision",
        "2",
        "--scope",
        "user",
    ],
    &["memory", "save", "some text"],
    &[
        "memory",
        "save",
        "--name",
        "deploy",
        "--type",
        "reference",
        "--scope",
        "workspace",
        "--workspace",
        "wks_1",
        "--description",
        "d",
        "--file",
        "-",
    ],
    &["memory", "edit", "deploy", "--project", "prj_1"],
    &[
        "memory",
        "edit",
        "deploy",
        "--body",
        "b",
        "--rename",
        "deploy-2",
        "--expected-revision",
        "3",
    ],
    &["memory", "rm", "deploy", "--reason", "stale"],
    &["memory", "restore", "mem_1", "--revision", "2"],
    &["memory", "export", "out", "--scope", "user", "--force"],
    &[
        "memory",
        "import",
        "in",
        "--project",
        "prj_1",
        "--on-conflict",
        "update",
    ],
    &["memory", "instructions", "--session", "ses_1", "--content"],
];

#[test]
fn every_command_parses() {
    for args in VALID {
        if let Err(error) = parse(args) {
            panic!("`craft {}` must parse: {error}", args.join(" "));
        }
    }
}

/// Every leaf of the clap tree appears in `VALID`, so a new command cannot be
/// added without a parsing test.
#[test]
fn every_leaf_command_is_covered() {
    fn leaves(command: &clap::Command, prefix: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
        let subs: Vec<&clap::Command> = command
            .get_subcommands()
            .filter(|c| c.get_name() != "help")
            .collect();
        if subs.is_empty() {
            out.push(prefix.clone());
        }
        for sub in subs {
            prefix.push(sub.get_name().to_owned());
            leaves(sub, prefix, out);
            prefix.pop();
        }
    }
    let mut all = Vec::new();
    leaves(&Cli::command(), &mut Vec::new(), &mut all);
    assert!(
        all.len() > 60,
        "the tree shrank unexpectedly: {}",
        all.len()
    );
    for leaf in all {
        let covered = VALID.iter().any(|args| {
            args.len() >= leaf.len() && args.iter().zip(&leaf).all(|(a, b)| *a == b.as_str())
        });
        assert!(covered, "no parsing test for `craft {}`", leaf.join(" "));
    }
}

#[test]
fn every_command_and_argument_has_help_text() {
    fn walk(command: &clap::Command, path: &str) {
        assert!(
            command
                .get_about()
                .is_some_and(|a| !a.to_string().trim().is_empty()),
            "`{path}` has no about text"
        );
        for arg in command.get_arguments() {
            if arg.is_hide_set() {
                continue;
            }
            assert!(
                arg.get_help()
                    .is_some_and(|h| !h.to_string().trim().is_empty()),
                "argument `{}` of `{path}` has no help text",
                arg.get_id()
            );
        }
        for sub in command.get_subcommands() {
            walk(sub, &format!("{path} {}", sub.get_name()));
        }
    }
    let mut command = Cli::command();
    command.build();
    walk(&command, "craft");
}

#[test]
fn help_and_version_render() {
    let help = Cli::command().render_long_help().to_string();
    for word in [
        "session",
        "daemon",
        "permission",
        "--json",
        "--socket",
        "Exit codes",
    ] {
        assert!(help.contains(word), "help lacks `{word}`");
    }
    let error = parse(&["--help"]).unwrap_err();
    assert_eq!(error.kind(), clap::error::ErrorKind::DisplayHelp);
    assert_eq!(error.exit_code(), 0);
    let error = parse(&["--version"]).unwrap_err();
    assert_eq!(error.kind(), clap::error::ErrorKind::DisplayVersion);
    let error = parse(&["session", "attach", "--help"]).unwrap_err();
    assert!(error.to_string().contains("Ctrl-C detaches"));
}

#[test]
fn usage_errors_exit_with_code_2() {
    let invalid: &[&[&str]] = &[
        &["no-such-command"],
        &["session"],
        &["session", "attach"],
        &["session", "send", "ses_1"],
        &["session", "send", "ses_1", "text", "--stdin"],
        &["session", "send", "ses_1", "text", "--wait-timeout", "5"],
        &["session", "transcript", "ses_1", "--latest", "--after", "3"],
        &[
            "session",
            "fork",
            "ses_1",
            "--turn",
            "trn_1",
            "--checkpoint",
            "chk_1",
        ],
        &["permission", "approve"],
        &["permission", "approve", "apr_1", "--scope", "forever"],
        &["permission", "list", "--interval", "3"],
        &["workspace", "create", "--name", "w"],
        &["diagnostics", "export", "ses_1", "--include-raw"],
        &["replay", "create", "ses_1", "--mode", "nonsense"],
        &["completions", "tcsh"],
        &["--socket", "/a", "--url", "ws://b", "version"],
        &["--timeout", "soon", "version"],
        &["daemon", "logs", "-n", "many"],
        &["a prompt without -p"],
        &["--output-format", "json"],
        &["-p", "x", "--output-format", "yaml"],
        &["-p", "x", "--permission-mode", "yolo"],
        &["-c", "-r", "ses_1"],
        &["session", "list", "-p"],
        &["memory", "list", "--project", "prj_1", "--session", "ses_1"],
        &["memory", "list", "--scope", "galaxy"],
        &["memory", "save", "text", "--body", "b"],
        &["memory", "save", "--body", "b", "--file", "f"],
        &["memory", "restore", "deploy"],
        &["memory", "instructions"],
        &["memory", "import", "in", "--on-conflict", "merge"],
    ];
    for args in invalid {
        match parse(args) {
            Ok(_) => panic!("`craft {}` must be rejected", args.join(" ")),
            Err(error) => assert_eq!(error.exit_code(), 2, "`craft {}`", args.join(" ")),
        }
    }
}

#[test]
fn a_token_can_never_be_passed_as_an_argument() {
    assert!(parse(&["--token", "abc", "version"]).is_err());
    let command = Cli::command();
    let names: Vec<&str> = command
        .get_arguments()
        .filter_map(|a| a.get_long())
        .collect();
    assert!(names.contains(&"token-file"));
    assert!(!names.contains(&"token"));
}

#[test]
fn agents_opens_the_terminal_ui_on_the_hub() {
    let cli = parse(&["agents"]).unwrap();
    assert!(matches!(cli.command, Some(Command::Agents)));
    assert!(parse(&["agents", "extra"]).is_err());
}

#[test]
fn global_flags_work_before_and_after_the_command() {
    let before = parse(&["--json", "--quiet", "--timeout", "5", "session", "list"]).unwrap();
    let after = parse(&["session", "list", "--json", "-q", "--timeout", "5"]).unwrap();
    for cli in [before, after] {
        assert!(cli.global.json && cli.global.quiet);
        assert_eq!(cli.global.timeout, Some(5));
        assert!(matches!(
            cli.command,
            Some(Command::Session {
                command: SessionCommand::List { .. }
            })
        ));
    }
    let cli = parse(&[
        "--config",
        "/c.toml",
        "--log-level",
        "debug",
        "--no-color",
        "--socket",
        "/s",
        "--token-file",
        "/t",
        "version",
    ])
    .unwrap();
    assert_eq!(cli.global.config.unwrap().to_str(), Some("/c.toml"));
    assert_eq!(cli.global.log_level.as_deref(), Some("debug"));
    assert!(cli.global.no_color);
    assert_eq!(cli.global.socket.unwrap().to_str(), Some("/s"));
    assert_eq!(cli.global.token_file.unwrap().to_str(), Some("/t"));
}

#[test]
fn arguments_land_in_the_right_fields() {
    let cli = parse(&[
        "session", "attach", "ses_1", "-f", "--after", "7", "--type", "turn.*",
    ])
    .unwrap();
    let Some(Command::Session {
        command:
            SessionCommand::Attach {
                session_id,
                after,
                follow,
                types,
                ..
            },
    }) = cli.command
    else {
        panic!("expected session attach");
    };
    assert_eq!(
        (session_id.as_str(), after, follow),
        ("ses_1", Some(7), true)
    );
    assert_eq!(types, vec!["turn.*"]);

    let cli = parse(&["turn", "start", "ses_1", "hi", "--wait"]).unwrap();
    let Some(Command::Turn {
        command: TurnCommand::Start(send),
    }) = cli.command
    else {
        panic!("expected turn start");
    };
    assert_eq!(send.text.as_deref(), Some("hi"));
    assert!(send.wait && !send.stdin);

    let cli = parse(&["permission", "reject", "apr_1", "--reason", "too risky"]).unwrap();
    let Some(Command::Permission {
        command: PermissionCommand::Reject {
            approval_id,
            reason,
        },
    }) = cli.command
    else {
        panic!("expected permission reject");
    };
    assert_eq!(approval_id, "apr_1");
    assert_eq!(reason.as_deref(), Some("too risky"));

    let cli = parse(&["daemon", "start", "--foreground", "--", "--port", "9"]).unwrap();
    let Some(Command::Daemon {
        command: DaemonCommand::Start(start),
    }) = cli.command
    else {
        panic!("expected daemon start");
    };
    assert!(start.foreground);
    assert_eq!(start.launch.daemon_args, vec!["--port", "9"]);
    assert_eq!(start.launch.wait_timeout, 30);

    let cli = parse(&["config", "migrate", "--write"]).unwrap();
    assert!(matches!(
        cli.command,
        Some(Command::Config {
            command: ConfigCommand::Migrate {
                file: None,
                write: true
            }
        })
    ));

    let cli = parse(&["diagnostics"]).unwrap();
    let Some(Command::Diagnostics(args)) = cli.command else {
        panic!("expected diagnostics");
    };
    assert!(args.command.is_none());
    let cli = parse(&["diagnostics", "export", "ses_1", "--out", "b.json"]).unwrap();
    let Some(Command::Diagnostics(args)) = cli.command else {
        panic!("expected diagnostics");
    };
    let Some(DiagnosticsCommand::Export(export)) = args.command else {
        panic!("expected export");
    };
    assert!(
        !export.include_raw,
        "exports are sanitized unless asked otherwise"
    );
    assert_eq!(export.out.unwrap().to_str(), Some("b.json"));

    assert!(
        parse(&[]).unwrap().command.is_none(),
        "no command opens the TUI"
    );
}

#[test]
fn completions_cover_the_command_tree() {
    use clap_complete::Shell;
    for shell in [
        Shell::Bash,
        Shell::Zsh,
        Shell::Fish,
        Shell::PowerShell,
        Shell::Elvish,
    ] {
        let script = craft_cli::commands::completions::script(shell);
        assert!(script.len() > 1000, "{shell} script is suspiciously short");
        for word in ["session", "daemon", "permission", "attach"] {
            assert!(script.contains(word), "{shell} script lacks `{word}`");
        }
    }
}

#[test]
fn launch_flags_parse_like_claude_code() {
    use craft_cli::cli::{InputFormatArg, OutputFormatArg, PermissionModeArg};

    let cli = parse(&[
        "-p",
        "fix it",
        "--output-format",
        "stream-json",
        "--include-partial-messages",
        "--permission-mode",
        "acceptEdits",
        "--allowedTools",
        "Bash,Read",
        "--allowedTools",
        "Edit",
        "--disallowedTools",
        "WebFetch",
        "--max-turns",
        "3",
        "--model",
        "m",
    ])
    .unwrap();
    assert!(cli.command.is_none());
    let launch = &cli.launch;
    assert!(launch.print);
    assert_eq!(launch.prompt.as_deref(), Some("fix it"));
    assert_eq!(launch.output_format, Some(OutputFormatArg::StreamJson));
    assert!(launch.include_partial_messages);
    assert_eq!(launch.permission_mode, Some(PermissionModeArg::AcceptEdits));
    assert_eq!(launch.allowed_tools, vec!["Bash,Read", "Edit"]);
    assert_eq!(launch.disallowed_tools, vec!["WebFetch"]);
    assert_eq!(launch.max_turns, Some(3));
    assert_eq!(launch.model.as_deref(), Some("m"));

    // The prompt may come before or after the flags; -p may follow it.
    let late = parse(&["explain", "-p", "--output-format", "json"]).unwrap();
    assert_eq!(late.launch.prompt.as_deref(), Some("explain"));
    assert_eq!(late.launch.output_format, Some(OutputFormatArg::Json));

    let piped = parse(&["-p", "--input-format", "stream-json"]).unwrap();
    assert_eq!(piped.launch.input_format, Some(InputFormatArg::StreamJson));
    assert!(piped.launch.prompt.is_none());

    // --resume takes an optional id; alone it means "the session picker".
    let picker = parse(&["--resume"]).unwrap();
    assert_eq!(picker.launch.resume.as_deref(), Some(""));
    assert_eq!(picker.launch.resume_id(), None);
    let by_id = parse(&["-r", "ses_1"]).unwrap();
    assert_eq!(by_id.launch.resume_id(), Some("ses_1"));
    let cont = parse(&["-c", "--model", "m"]).unwrap();
    assert!(cont.launch.continue_session);
    let modes = parse(&["-p", "x", "--permission-mode", "bypassPermissions"]).unwrap();
    assert_eq!(
        modes.launch.permission_mode,
        Some(PermissionModeArg::BypassPermissions)
    );

    // Global flags still combine with subcommands; launch flags do not (a
    // launch flag before a subcommand is rejected at run time, exit 2).
    let plain = parse(&["--json", "session", "list"]).unwrap();
    assert!(!plain.launch.any());
    if let Ok(mixed) = parse(&["-p", "x", "session", "list"]) {
        assert!(mixed.launch.any() && mixed.command.is_some());
    }
}
