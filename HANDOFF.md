# Configuration profiles: handoff

Branch `worktree-agent-af21a48f7f3fd7761`, based on `origin/worktree-agent-aaa3567c50192b347` (`030dd62`).
Task: implement named configuration profiles (owner request).
Design, fully decided: `docs/adr/0031-configuration-profiles.md`. Read it first; implement exactly that.

Stopped on 2026-12-03 at the owner's request (winding down), at a clean point.

## Done

- ADR 0031 (definition, merge, selection, precedence, scopes, protocol, trust, naming, prior art incl. Claude Code docs).
- `craft-config`: the two new ordinary keys and the selector key, in model, schema and validation:
  `default_profile`, `agent.default_reasoning_effort` (`ReasoningEffortSetting`),
  `permissions.default_mode` (`PermissionModeSetting`; `bypass` without `allow_bypass_mode` is an error).
  `cargo check -p craft-config --all-targets` passes. **No tests were run** and nothing consumes the keys yet.
  Other crates were not re-checked: a struct literal of `AgentConfig`/`PermissionsConfig`/`CraftConfig` without `..Default::default()` elsewhere would now fail to compile (none was found by grep, not verified by a workspace check).

## Not started (in the intended order)

1. `craft-config/src/loader.rs` (see ADR §1 to §3, §6):
   - `LayerKind::Profile` between `Workspace` and `Session` (`merge.rs`).
   - In `load_outcome`: expand all sources to pieces first; merge file pieces (<= Workspace); take `profiles` out of the merged table (and out of later pieces) into the definitions; pick the selection (`with_profile(name)` > `CRAFT_PROFILE` in the env snapshot > `default_profile`); overlay the profile as a `Profile` layer; then merge session/env/CLI pieces. Unknown name: error diagnostic listing the names.
   - `prepare_file_layer`: for untrusted project/workspace layers keep `profiles` but filter each profile to `UNTRUSTED_LAYER_ALLOWED_SECTIONS` + `description`; drop `default_profile` with a warning.
   - `<config dir>/profiles/<name>.toml` as user-layer pieces (list the directory; never join a requested name into a path).
   - Validation per defined profile: structure (root schema minus `config_version`/`default_profile`/`profiles`, plus `description`), type errors, and `CraftConfig::validate` with the profile applied; report only findings that the no-profile run does not have, with path `profiles.<name>.<key>`.
   - Public result: `ConfigProfiles` / `ConfigProfile` (name, description, origins, keys with scope `Session|Client|Daemon`, ignored daemon keys, session-scoped values won by the `Profile` layer), on `LoadOutcome` and `ResolvedConfig`.
   - Tests in `tests/loader.rs`: parse, multi-layer merge, precedence vs layers/env/`--set`, unknown name, `default_profile`, daemon-scoped keys, untrusted project profiles, profile files.
2. Domain: `SessionConfig.config_profile: Option<String>` (JSON-stored; no migration), inherited in `overlay_on`.
3. Application: port `ConfigProfileCatalog` (model it on `SkillCatalog`); `CreateSession` gains the profile name and an optional permission mode (check the bypass gate before creating; emit `session.permission_mode_changed` with `session.created`); `SessionControlService::set_profile` mirroring `set_model`.
4. Protocol: `profile.list`, `profile` on `session.create`, `configuration.profile`, `session.set_profile`; golden tests; method-count tests (`tests/registry.rs`, `tests/debugging.rs`); `Method::ALL` in `craft-client/src/api.rs`.
5. Server: handlers `profile` namespace + `session.create`/`set_profile`, mapping, `status.rs`; then `CRAFT_BLESS=1 cargo test -p craft-server --test status_doc --test event_conformance`.
6. Daemon: adapter over `ConfigLoader` (daemon files + the session workspace's `.craft/config.toml` and `.craft/workspace.toml`, untrusted), `craft-daemon --profile`, base defaults from the two new keys for sessions without a profile; e2e test (two sessions, two profiles, one without).
7. CLI: global `--profile`, `craft config profiles`, pass the name on `session.create`; flag parsing test.
8. TUI: profile line in `/status` (+ snapshot); `/profile` picker is optional.
9. Docs: `docs/getting-started/configuration.md` (Profiles section, reference rows for the three new keys), `docs/api/*`, README, CHANGELOG, parity row in `docs/tui/claude-code-parity.md` (do not recompute §4.1).

## Findings worth keeping

- The daemon loads system + user + env only (`craft-daemon/src/cli.rs::load`); the CLI adds the project layer of the cwd (`craft-cli/src/context.rs`).
- Nearly all of `CraftConfig` is consumed once at daemon composition; per-session settings live on the session (`configuration.*`, `permission_mode`). `session.default_execution_mode` has no consumer today.
- New sessions always start in permission mode `default` (`Session::build`); `set_permission_mode` gates `bypass` on `approval_policy.bypass_mode_enabled()`.
- Claude Code has no named profiles (`--settings`, `--setting-sources`, `CLAUDE_CONFIG_DIR` are the nearest); URLs are in the ADR.
- The worktree guard rejects compound `git` commands (loops, `$(...)`); use plain single git commands.

## Rules

Commit and push after each step (`git push origin worktree-agent-af21a48f7f3fd7761`). Never commit `Cargo.lock`.
Scan diffs for secret-shaped literals before pushing. Merge the latest
`origin/worktree-agent-aaa3567c50192b347` (or the `integration-wave-2` tag) before the final gates.
Commit trailer follows the model that did the work.
