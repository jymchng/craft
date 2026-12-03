# Configuration profiles: handoff

Branch `worktree-agent-af21a48f7f3fd7761`, based on `origin/worktree-agent-aaa3567c50192b347` (`030dd62`).
Task: implement named configuration profiles (owner request). Design: `docs/adr/0031-configuration-profiles.md`.

## State

- [x] ADR 0031 written and committed.
- [ ] `craft-config`: `[profiles.<name>]`, `default_profile`, `profiles/<name>.toml`, `LayerKind::Profile`, selection, trust filter, validation, `ConfigProfiles`.
- [ ] New keys `agent.default_reasoning_effort`, `permissions.default_mode`.
- [ ] Domain `SessionConfig.config_profile`; application `ConfigProfileCatalog` port; `CreateSession` profile handling; `set_profile`.
- [ ] Protocol `profile.list`, `session.create.profile`, `configuration.profile`, `session.set_profile`; client `Method::ALL`; server handlers and status table; blessed docs.
- [ ] Daemon adapter and `--profile`; e2e test.
- [ ] CLI `--profile`, `craft config profiles`; TUI `/status`.
- [ ] Docs: configuration guide, docs/api, README, CHANGELOG, parity row.

## Rules

Commit and push after each step. Never commit `Cargo.lock`. Merge the latest
`origin/worktree-agent-aaa3567c50192b347` before the final gates.
