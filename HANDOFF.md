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

- [x] `44ca573` WIP from Fable (craft-config `runtime_dir.rs`, `paths.rs`).
- [ ] Review and test WIP in craft-config.
- [ ] Daemon: establish runtime dir in `Daemon::build`, log refusals.
- [ ] CLI: establish before start/autostart, warnings, status rows.
- [ ] Private modes for lock / pid / socket regardless of umask.
- [ ] Tests (unit, umask 0002/022, e2e fallback).
- [ ] Spec + docs + CHANGELOG + parity rows + research index.
