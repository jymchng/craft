# Configuration profiles: handoff

Branch `worktree-agent-af21a48f7f3fd7761`, based on `origin/worktree-agent-aaa3567c50192b347` (`030dd62`).
Task: implement named configuration profiles (owner request).
Design, fully decided: `docs/adr/0031-configuration-profiles.md`. Read it first; implement exactly that.
Continued by Opus 5.5 after the Fable agent was rate limited.

## State (2026-12-03)

Code for all nine steps is written. Verified so far:

- `craft-config` (loader, profile layer, selection, untrusted filtering, profile files,
  per-profile validation, `ConfigProfiles`): `cargo test -p craft-config` green.
- `craft-domain` (`SessionConfig.config_profile`, inherited in `overlay_on`): tests green.

Written, **not yet compiled/tested** (verify in this order, one crate at a time):

1. `craft-application`: port `ports/config_profiles.rs` (`ConfigProfileCatalog`), service
   `services/config_profiles.rs` (`ConfigProfileService`, `apply_for_create`), `CreateSession`
   `profile` + `permission_mode`, `SessionControlService::set_profile`, tests
   `tests/services_config_profiles.rs`.
2. `craft-protocol`: `dto/profile.rs`, `methods/profile.rs`, `profile` on `session.create`,
   `configuration.profile`, registry lines, fixtures, `tests/golden_profiles.rs`, counts.
3. `craft-client`: `sessions().set_profile`, `profiles().list`.
4. `craft-server`: `handlers/profile.rs`, mapping, `status.rs`, `tests/ns_profiles.rs`; then
   `CRAFT_BLESS=1 cargo test -p craft-server --test status_doc --test event_conformance`.
5. `craft-daemon`: `adapters/config_profiles.rs`, `--profile`, compose wiring, `tests/e2e_profiles.rs`.
6. `craft-cli`: global `--profile`, `Ctx::session_profile`, `craft config profiles`, profile on
   `session create`, `-p` and TUI; tests in `tests/cli_args.rs`, `tests/direct.rs` (run under `umask 022`).
7. `craft-tui`: `TuiOptions::session_profile` added to every `session.create`, `/status` line
   `config profile`, snapshot `status_configuration_profile_80x24` (new: accept with
   `INSTA_UPDATE=always`, review), `UPDATE_DOCS=1 cargo test -p craft-tui --test docs`.
8. Docs done: configuration reference, `docs/api/{requests,compatibility,cli-output}.md`, README,
   CHANGELOG, parity row (§2.9). `docs/api/implementation-status.md` comes from the bless step.

Struct literals of `SessionConfig` / `SessionCreateParams` / `CreateSession` elsewhere may need the new fields.

## Decisions

- Explicit request fields beat the profile field by field (provider and model are not paired).
- Sessions naming no profile get the daemon's startup selection (no file I/O per create);
  base defaults (`agent.default_reasoning_effort`, `permissions.default_mode`) only fill effort and mode.
- `configuration.profile` is output-only on `session.update` (label preserved); accepted as an alias on `session.create`.
- The CLI sends `profile` only when `--profile` or `CRAFT_PROFILE` selects one; `default_profile` is applied by the daemon.

## Rules

Commit and push after each step (`git push origin worktree-agent-af21a48f7f3fd7761`). Never commit `Cargo.lock`.
Scan diffs for secret-shaped literals before pushing. No clippy. Plain single git commands only.
Merge the latest `origin/worktree-agent-aaa3567c50192b347` before the final gates.
Commit trailer follows the model that did the work.
