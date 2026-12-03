# ADR 0031: Configuration profiles

* Status: accepted
* Date: 2026-12-03
* Context: owner request "For configurations, please implement Profiles";
  `docs/getting-started/configuration.md` (layers, trust model), ADR 0005
  (protocol), ADR 0007 (crate boundaries), `docs/development/lessons-learned.md`
  §1 (sessions are equivalent).
* Numbering: 0016 to 0024 are taken on the integration branch and 0030 by the
  scratch-workspace branch; 0031 was free on every `worktree-agent-*` branch
  on 2026-12-03.

## Context

A user wants to switch between named bundles of settings, such as `work`,
`local-models`, `cautious` and `fast`, without editing files or exporting a
dozen environment variables each time.

### Naming: "configuration profile" is not "agent profile"

craft already has **agent profiles**: the definition of an agent (prompt, tool
set, model, budgets), `AgentProfile` in `craft-runtime`, selected by
`configuration.agent_profile` on a session. This ADR adds a different thing.

| | Agent profile | Configuration profile (this ADR) |
|---|---|---|
| What it is | The definition of one agent type | A named partial configuration |
| Where it is defined | Built in, or agent definition files | `[profiles.<name>]` in `config.toml`, or `profiles/<name>.toml` |
| Selected by | `configuration.agent_profile`, the `Agent` tool | `configuration.profile`, `craft --profile`, `CRAFT_PROFILE`, `default_profile` |
| Rust types | `AgentProfile`, `AgentRegistry` | `ConfigProfile`, `ConfigProfiles`, `ConfigProfileCatalog` |

Documentation always says "configuration profile". Code never uses a bare
`Profile` type name for it. On the wire the session field is
`configuration.profile` (next to the existing `configuration.agent_profile`)
and the methods are `profile.list` and `session.set_profile`; their
descriptions say "configuration profile".

### Prior art

| Product | What it offers | Status |
|---|---|---|
| Codex | `-p/--profile <name>` layers a named configuration over the user configuration; older versions used `[profiles.<name>]` tables in `config.toml` with a top-level `profile = "x"` selector. Explicit flags and `-c` overrides beat the profile. The status line can show the profile. | Documented in this repository: `docs/research/tui/codex-tui-features.md` §2.12, `docs/research/tui/source-notes/codex-03-approvals-modes.md` §10 |
| deepseek-harness | `--profile <name>` selects a harness profile directory (`$DSH_HOME/profiles/<name>/`) holding a base bundle and a user patch. | Documented in this repository: `docs/research/tui/deepseek-harness-tui-features.md` |
| Claude Code | **No named profiles.** The nearest mechanisms are: `--settings <file-or-json>` (one extra settings layer for one session, above user/project/local files and below managed settings); `--setting-sources user,project,local` (which files load); `CLAUDE_CONFIG_DIR` (a whole separate configuration directory); and per-key flags and variables (`--model`, `--effort`, `--permission-mode`, `ANTHROPIC_MODEL`). `permissions.defaultMode` values `auto` and `bypassPermissions` are ignored in project and local files. | Documented: <https://code.claude.com/docs/en/settings.md> ("Change a setting for one session", "Settings precedence", "A value you set is ignored"), <https://code.claude.com/docs/en/cli-reference.md> (`--settings`, `--setting-sources`), read 2026-12-03 |

craft follows the Codex shape (named tables, a flag, flags beat the profile)
and adds what a daemon with many clients needs: a per-session choice that every
client can make through the protocol, and a listing method.

### What the existing configuration looks like

* `ConfigLoader` merges layers: defaults, system, user, project, workspace,
  session, environment, CLI. Project and workspace files come from
  repositories and may only set the `agent` and `session` sections unless the
  caller trusts them.
* The daemon loads its configuration once at start (system, user, environment;
  no project layer) and composes itself from it. Nearly every key is therefore
  **daemon-wide**: listeners, storage, workers, providers, MCP servers,
  permission rules, retry policy.
* What differs **per session** is not in `CraftConfig` but on the session:
  `configuration.provider`, `.model`, `.reasoning_effort`, budgets, tool lists,
  and `permission_mode`. Only `agent.default_provider` and
  `agent.default_model` have configuration keys, used as the daemon default.

## Decision

### 1. Definition

A configuration profile is a named partial configuration:

```toml
default_profile = "work"            # optional

[profiles.work]
description = "Day job: hosted models, ask before acting"
agent.default_provider = "anthropic"
agent.default_model = "claude-sonnet-4-5"

[profiles.cautious]
description = "Read-only planning"
permissions.default_mode = "plan"
agent.default_reasoning_effort = "high"

[profiles.fast]
agent.default_model = "claude-haiku-4-5"
agent.default_reasoning_effort = "low"
```

* Inside `[profiles.<name>]` the keys and the schema are those of the top
  level. Three top-level keys are not allowed inside a profile:
  `config_version`, `default_profile` and `profiles` (no nesting, no profile
  inheritance). One key exists only inside a profile: `description` (a string).
* Names match `[A-Za-z0-9_-]{1,64}`.
* A profile may also be one file, `<config dir>/profiles/<name>.toml`, whose
  top level is the profile's content. These files belong to the user layer
  and are merged over the user file's `[profiles.<name>]` table.
* **Merging definitions.** `profiles` is merged like every other table: key by
  key across layers, higher layer wins, arrays replaced whole. A project file
  can therefore refine the user's `work` profile for one repository, within
  the trust rules below. `profile.list` reports every layer that contributed.

Two new top-level keys make profiles useful for the settings people actually
switch. Both are ordinary keys that also work without any profile:

| Key | Type | Default | Meaning |
|---|---|---|---|
| `agent.default_reasoning_effort` | `minimal` \| `low` \| `medium` \| `high` | unset | Reasoning effort of new sessions that do not set one. |
| `permissions.default_mode` | `default` \| `accept_edits` \| `plan` \| `bypass` | unset (`default`) | Permission mode of new sessions. `bypass` still needs `permissions.allow_bypass_mode`. |

### 2. Selection

Highest first:

1. The session's own choice: `profile` on `session.create`, or
   `session.set_profile` later.
2. `craft --profile <name>`.
3. The `CRAFT_PROFILE` environment variable.
4. `default_profile` in the configuration.

`craft --profile` and `CRAFT_PROFILE` are the choice of one client process:
the client loads its own configuration with that profile (connection and
`[tui]` settings) and sends the name as `profile` when it creates a session.
The daemon accepts `craft-daemon --profile` and `CRAFT_PROFILE` in the same
way for its own start. A session created without a `profile` gets the daemon's
selection (its flag, then its `CRAFT_PROFILE`, then `default_profile`).

An unknown name is an error that lists the names that exist. This holds for
the loader (`craft config validate`, daemon start) and for `session.create`
(`validation_error` on `profile`). With no profile selected anywhere and the
two new keys unset, nothing changes.

`default_profile` in a project or workspace file is ignored with a warning,
trusted or not being decided by the same switch as the rest of the file (see
§6): a repository must not select which of the user's profiles is active.

### 3. Precedence of values

The profile is one more layer, between the files and the overrides:

```text
defaults < system < user < project < workspace < PROFILE < session < CRAFT_* env < --set
```

So a profile beats every file, and environment variables and explicit flags
still beat the profile. Example:

```toml
# ~/.config/craft/config.toml
[agent]
default_model = "claude-sonnet-4-5"

[profiles.fast]
agent.default_model = "claude-haiku-4-5"
```

| Invocation | `agent.default_model` |
|---|---|
| `craft` | `claude-sonnet-4-5` (user file) |
| `craft --profile fast` | `claude-haiku-4-5` (profile) |
| `CRAFT_AGENT__DEFAULT_MODEL=m craft --profile fast` | `m` (environment beats profile) |
| `craft --profile fast --model x` | `x` for that session (explicit flag beats profile) |

`craft config show --provenance` names the layer `profile` and the source
``profile `fast` ``.

### 4. Daemon scope, client scope and session scope

Every key a profile sets has one of three scopes.

| Scope | Keys | When a profile's value applies |
|---|---|---|
| **Session** | `agent.default_provider`, `agent.default_model`, `agent.default_reasoning_effort`, `permissions.default_mode` | For each session that uses the profile. |
| **Client** | `tui.*` | In the client process started with the profile (`craft --profile`, `CRAFT_PROFILE`, `default_profile`). |
| **Daemon** | Everything else (`server`, `database`, `execution`, `providers`, `mcp`, `permissions.rules`, `retry`, …) | Only when the daemon itself starts with the profile. Changing them needs a daemon restart. |

A session's profile applies **only its session-scoped keys**. Daemon-scoped
keys in a profile used per session are **ignored with a warning**, not an
error, because the same profile is valid as the daemon's start-up profile. The
warning appears in `profile.list` (`ignored_keys` per profile), in
`craft config profiles`, and on stderr when `craft --profile` selects such a
profile.

How a session's profile is applied (the daemon does this at `session.create`
and `session.set_profile`):

1. The daemon resolves the profile with the loader: its own files, plus the
   project and workspace files of the session's workspace (untrusted, §6), the
   profile, then its environment and command-line overrides.
2. A session-scoped key contributes when the profile sets it and no
   environment variable or `--set` override beats it.
3. Explicit values in the request win (`configuration.model` beats the
   profile's model). The remaining values are written into the session:
   `configuration.provider`, `.model`, `.reasoning_effort` and
   `permission_mode`. The profile's name is recorded as
   `configuration.profile`.
4. A key the profile leaves unset falls back to the daemon's configuration,
   exactly as for a session without a profile.

The values are **materialised on the session**: a session keeps what its
profile said when it was applied, across daemon restarts and later edits of
the profile. `session.set_profile` re-applies a profile.

**Sessions stay equivalent.** A child session, fork or delegated agent
inherits its parent's `configuration.profile` and the materialised values
through the existing `SessionConfig::overlay_on`, unless it sets its own. A
child that names another profile gets that profile in full. Nothing is
compared with, clamped to or narrowed against the parent.

### 5. Protocol (additive)

| Addition | Shape |
|---|---|
| `profile.list` | Params: optional `session_id` or `workspace_id` (adds that workspace's project and workspace files). Result: `items[]` of `{name, description?, sources[] {layer, source}, keys[] {key, scope}, ignored_keys[], problems[]}`, plus `default_profile?` (the daemon's selection). Read-only, any authenticated caller. |
| `session.create` | New optional param `profile`. |
| `session.set_profile` | `{session_id, profile, expected_revision?}`; `profile: null` clears the label and keeps the values. Applies from the next turn, like `session.set_model`. Editor access; the permission-mode part follows the rules of `session.set_permission_mode`. |
| `Session.configuration.profile` | The active configuration profile, in every session DTO (`session.get`, `session.list`, hub rows that carry the configuration). |

No event type is added: `session.updated` (`changed_fields` includes
`config.profile`) and `session.permission_mode_changed` already describe the
changes. No database migration: the session configuration is stored as JSON
and the new field defaults to absent.

### 6. Validation and trust

* A profile goes through the same checks as the top level: unknown keys with
  suggestions, literal secrets, type errors, and the semantic validation of
  the configuration **with the profile applied** (so a profile that sets
  `server.allow_remote = true` without token authentication is reported).
  Findings carry the path `profiles.<name>.<key>` and are reported for every
  defined profile, selected or not: `craft config validate` and
  `craft-daemon --check` show them.
* **Repository files are untrusted.** A `[profiles.<name>]` table in a project
  or workspace file is filtered with the same allow-list as the file's top
  level: only `agent`, `session` and `description` survive; anything else is
  dropped with a warning. A cloned repository can therefore not use a profile
  to add an MCP server, change a provider `base_url`, open a listener, or set
  `permissions.default_mode`. `default_profile` in such a file is ignored.
  `ConfigLoader::trust_repository_layers(true)` lifts both, as it does today.
* What a repository profile can still do is what a repository's top-level
  `agent` section can already do: pick the model, provider and effort for
  sessions in that repository, among the providers the user configured.
* Profile names from the wire are validated against the name pattern before
  any file is read; a name never becomes part of a path on the daemon (profile
  files are discovered by listing `profiles/`, not by joining a requested
  name).
* The daemon reads profile definitions when a session asks for one, so edits
  apply to the next `session.create` without a restart; a broken file then
  fails that request with the loader's diagnostics, and sessions that do not
  name a profile are unaffected.

### 7. Clients

* `craft --profile <name>` (global flag): the TUI, `-p`, `craft session
  create`. `craft config profiles` lists the profiles from the files, without
  a daemon. `craft config show|validate` honour the selection.
* TUI: `/status` shows the session's configuration profile.

## Consequences

* The crate split is kept: `craft-config` defines, merges, validates and
  resolves profiles and knows nothing about sessions; `craft-application`
  owns the `ConfigProfileCatalog` port and applies resolved values to
  sessions; `craft-daemon` adapts one to the other; clients only use the
  protocol.
* Materialising values means editing a profile does not change running
  sessions. That is deliberate (durable sessions, ADR 0002) and matches
  `session.set_model`.
* A per-session profile cannot change daemon-wide behaviour. Users who want a
  different provider set or MCP servers per profile run the daemon with that
  profile. Budgets, tool lists and context settings have no configuration keys
  yet, so profiles cannot set them; adding such keys later makes them
  available to profiles with no further design.

## Alternatives considered

* **One file per profile only** (current Codex): simple, but a profile could
  not be refined per project and a single shareable file is convenient. Both
  forms are supported; the file form is a thin addition.
* **Client-side resolution** (the CLI resolves the profile and sends plain
  `configuration` values): no protocol change, but web, mobile and SDK clients
  would each need a TOML loader and the session would not know its profile.
  Rejected (AGENTS.md §2.4, protocol first).
* **Error on daemon-scoped keys in a per-session profile**: rejected, because
  one profile is legitimately used both ways.
* **Live binding** (a session follows later edits of its profile): rejected;
  it makes a durable session's behaviour depend on a mutable file.
