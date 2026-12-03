# HANDOFF: runtime and daemon directory parity (integration wave 2.5)

Branch `worktree-agent-a02fbd282e9bbe994`, based on `main` `a95b7b1`.
Owner of this handoff: Opus 5.5 (took over from Fable after its rate limit).
Delete this file in the final commit once the gate is green.

## Task

Runtime directory resolution with validation, refusal messages, stale
recovery, umask-independent private modes; spec
`docs/research/tui/claude-code-daemon-directories.md`; docs; tests. Reference
study (read only): `/root/golang_projects/sxh/docs/cc-parity/research/runtime-dirs.md`.

## Decisions so far

- No `--runtime-dir` flag: Claude Code's explicit flag
  (`--messaging-socket-path`) maps to craft's existing `--socket`; the
  runtime directory's explicit setting is `CRAFT_RUNTIME_DIR` (plus
  `PathOverrides::runtime_dir` for embedders and tests, source `Override`).
- Chain: `CRAFT_RUNTIME_DIR` (explicit, error without fallback) →
  `$XDG_RUNTIME_DIR/craft` → `<TMPDIR or /tmp>/craft-<uid>` → `<state>/run`.
- Degrade vs abort: refused automatic candidates are warnings and the next is
  tried; the daemon aborts when the explicit one or every candidate is refused.
- No per-home `<id>` folder (sxh ARCH-12): listed as remaining work.
- No daemon status file: the porting spec does not call for one; PERM-20
  (file tools refuse daemon state) is remaining work.

## State

- [x] `44ca573` WIP from Fable (craft-config `runtime_dir.rs`, `paths.rs`); reviewed, fixed,
      tested (`97a1cf2`).
- [x] Daemon: `lifecycle::runtime_dir::establish` in `DaemonBuilder::build`; lock/pid `0600`
      explicitly; new `tests/e2e_runtime_dir.rs` (not yet run).
- [x] CLI: establish before start/restart/autostart with `warning:` lines; status fields
      `runtime_dir`, `runtime_dir_source`; doctor; connect hint; control lock `O_NOFOLLOW`+0600;
      test fake daemon and pid fixtures write `0600`; new e2e test in `tests/daemon.rs`.
- [x] Spec `docs/research/tui/claude-code-daemon-directories.md`, daemon.md, configuration,
      installation, deployment/daemon troubleshooting, cli-output, CHANGELOG, parity rows,
      research index.
- [x] fmt check; `cargo check -p craft-daemon -p craft-cli -p craft-config --all-targets` clean.
- [x] craft-config tests (78 lib + 21 + 1 umask); craft-daemon `--lib` (93), `e2e_runtime_dir`
      (3), `e2e_crash` (3), `e2e_restart` (2) green (after the disk-full rerun).
- [ ] craft-cli under umask 0002 and 022; full craft-daemon tests; workspace check.
