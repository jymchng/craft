# Handoff: configuration profiles (ADR 0031)

- Branch: `worktree-agent-af21a48f7f3fd7761`, based on integration wave 2 at `030dd62`.
- The agent stopped on an API error (2026-12-03). The coordinator committed its uncommitted work as a WIP commit, unreviewed by tests.

## Done
- `a59da31`: ADR `docs/adr/0031-configuration-profiles.md`.
- WIP (`craft-config` only; not compiled or tested):
  - `CraftConfig.default_profile`;
  - `agent.default_reasoning_effort` (`ReasoningEffortSetting`);
  - `permissions.default_mode` (`PermissionModeSetting`): session defaults a profile can set;
  - schema entries and a validation start.

## Next
1. `cargo check -p craft-config --all-targets`, then finish validation.
2. Implement `[profiles.<name>]` parsing, merging across layers, selection precedence (session > `--profile` > `CRAFT_PROFILE` > `default_profile`) and trust rules, per the ADR.
3. Protocol `profile.list`, `session.create.profile`, active profile in session info; bless the generated docs.
4. CLI `--profile`; TUI `/status`; tests and docs per the original brief (see `PROGRESS.md` on `main`).
