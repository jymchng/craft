# ADR 0016: Agent Skills support (`craft-skills`)

- Status: Accepted
- Date: 2026-12-01
- Related: ADR 0007 (crate boundaries), 0011 (ports); PRD 01 §13.3; CLAUDE 6, 7, 12;
  `docs/extensions/skills.md`, `docs/extensions/skills-hook.md`

## Context

PRD 01 §13.3 asks for project-level and user-level skills with deterministic, documented
loading, declared tool needs and activation conditions. The runtime already had the extension
point (`SkillProvider`, `AgentProfile.skills`) but no implementation, and `skill.list` answered
"not yet".

The open Agent Skills format (a directory with `SKILL.md`: YAML front matter plus Markdown) is
what the `skills` CLI (`npx skills add`) installs for dozens of coding agents, with a lock file
(`skills-lock.json`) whose content hash is specified. The owner's goal: skills installed with
that CLI simply appear in Craft, and clients can list and activate them.

## Decision

1. **New crate `craft-skills`, depending on `craft-domain` only** (as ADR 0007 §7.2 already
   allows). It owns discovery, parsing, lock-file integrity, the cached `SkillRegistry` and
   progressive-disclosure rendering. The runtime adapter (`SkillProvider`) and the application
   port implementation (`SkillCatalog`) live in the composition root
   (`craft-daemon::adapters::SkillsAdapter`), so neither the runtime nor the application depends
   on the skills crate.
2. **No package manager.** Installing, updating and removing stay with the CLI. Craft reads the
   CLI's install locations: project `.agents/skills/` (plus configurable extra directories,
   default `.claude/skills/`), user `~/.agents/skills/` (where the CLI actually installs
   globally), `$XDG_CONFIG_HOME/agents/skills/` (the documented path) and `~/.claude/skills/`.
   Directories are deduplicated by canonical path (the CLI links `.claude/skills/<name>` to
   `.agents/skills/<name>`).
   Precedence is project, user, built-in, except in untrusted workspaces where trusted sources
   win (a repository cannot hijack the name of a user's skill). Each location is walked at most
   three levels deep in byte order; a shallower `SKILL.md` shadows nested ones; symlinks are
   followed by canonical path (loops skipped, project links confined to the workspace).
3. **YAML parser: `serde-saphyr` 2.2.** Evaluated with `cargo search` / `cargo info`:
   `serde_yaml` is deprecated and unmaintained; `serde_yml` is officially unmaintained (its last
   release is a deprecation shim); `serde_yaml_ng` and `serde_norway` are maintained forks but
   build on `unsafe-libyaml` (C translated to unsafe Rust) and are MIT only; `saphyr` /
   `yaml-rust2` are safe but have no serde integration of their own. `serde-saphyr` is
   `#![forbid(unsafe_code)]`, MIT OR Apache-2.0 (the workspace licence), actively released,
   designed for panic-free parsing, and has a parse **budget** (depth, nodes, events, aliases,
   anchors, documents) that defends against alias bombs and deep nesting. Only its
   `deserialize` feature is compiled. Front matter is parsed into a JSON value and validated
   field by field, so every problem becomes an actionable diagnostic and unknown fields are
   preserved.
4. **Integrity.** The lock hash is implemented exactly as the CLI README specifies (tested
   against its three vectors, the edge-case vector of the hands-on study
   `docs/research/skills-cli-study.md`, and, read-only, a real installation). Both the project
   lock (`skills-lock.json`, v2, `computedHash`) and the user-level lock (`.skill-lock.json`, v3,
   `skillFolderHash`) are read, never written. States use the CLI's vocabulary (`tracked`,
   `modified`, `untracked`, `unverifiable`, `missing`) plus `pending`. Hashing is lazy: scans
   never hash, `skill.list` verifies pending skills and caches by directory metadata, so prompts
   are never built behind a multi-megabyte hash. A verified mismatch is reported as `modified`
   with an `integrity_mismatch` warning and the skill stays usable by default
   (`IntegrityPolicy::Warn`, the owner's decision, as the study recommends because hand-editing a
   skill is a normal workflow); `IntegrityPolicy::Enforce` makes such a skill unavailable.
   Version 1 locks, empty hashes and non-UTF-8 file names are `unverifiable`.
5. **Trust is a caller input.** `SkillTrust` (`UntrustedProjects` by default, `AllProjects`,
   `Workspaces(set)`) is decided by the operator (`craft-daemon --trust-project-skills`).
   Untrusted project skills are listed with `trusted: false` and are never put into the model's
   context, neither in the catalog nor through agent profiles, unless the user explicitly
   activates one for a turn.
6. **Progressive disclosure.** An always-on, bounded catalog (name, description, path); full
   bodies only for activated skills (per-turn user activation via `turn.start` `skills`, or
   trusted skills in the agent profile); reference files, scripts and assets are never loaded
   automatically and bundled scripts are never executed by Craft.
7. **Skills are context, never authority.** Bodies are wrapped in a delimited block (closing tags
   inside are escaped) that states their origin and that they cannot change permissions, under
   the engine's untrusted-context header. Skill text never grants a tool or an approval.
   `allowed-tools` is handled as amended below (pre-approval for the turn).
8. **Durable activation.** The per-turn activation (`SkillActivation { name, arguments }`) is
   stored on the `Turn` (an additive, defaulted field of the stored document: no migration) and
   copied into the `TurnAssignment`, so a resumed turn sees the same skills.
9. **No background work.** The registry is a cheap-to-clone cache with explicit `reload()` (which
   returns a diff and diagnostics); `skill.list` rescans; a turn naming an unknown skill rescans
   once. File I/O is synchronous, bounded, and run on blocking threads by the adapter.

## Consequences

- Positive: any harness-compatible skill works in Craft without a Craft-specific package step;
  clients get one listing (`skill.list`) and one activation mechanism (`turn.start` `skills`)
  regardless of UI.
- Positive: repository text cannot change the turn's tools, inject untrusted text into the
  catalog or hijack user skill names; an untrusted project skill's `allowed-tools` applies only
  when the user explicitly activates the skill.
- Negative: a large skill (tens of MB) is hashed on every rescan when it has a lock entry; the
  limits bound the cost. Caching by file metadata is a possible follow-up.
- Negative: project skills are read on the daemon's host; workspaces on remote executors only get
  user and built-in skills.
- Claude Code `allowed-tools` names (`Read`, `Bash(git add:*)`) are mapped to Craft tool ids and
  patterns (see the amendment).
- Follow-up: a `[skills]` configuration section (trust list, integrity policy, extra
  directories); the TUI/CLI `/skills` UI over `skill.list` and the `turn.start` field.

## Amendment (2026-12-02): `allowed-tools` pre-approves

Owner decision: skills `allowed-tools` follows Claude Code. The listed tools are **pre-approved**
(no approval prompt) while the skill is active; they no longer change the turn's tools.

- `SkillSet::tool_limit`, `SkillProvider::tool_limit` and the runner's tool-list step were
  removed. `SkillSet::allowed_tools(&plan.activated)` reports the declared entries of the
  activated skills (the trust rules of decision 5 apply: an untrusted project skill counts only
  when the user activated it for the turn).
- The daemon's `SkillPreApprovals` (control plane) turns them into turn-scoped `Allow` rules
  (`craft_permissions::preapproval`: `Bash(git add:*)` becomes `shell_run` / `shell_bg_start`
  with the command pattern `git add *`; `Read` becomes `fs_read`; ...). The permission broker reads
  them through `PolicyStore::pre_approvals(scope, turn_id)`; worker processes read them over the
  worker channel (`policy_pre_approvals`).
- A pre-approval only replaces the prompt of the default policy: deny rules and explicit ask
  rules win, the permission mode applies afterwards (`plan` blocks mutations), paths outside the
  workspace still ask, and it ends with the turn.
- Auditable: `permission.list_policies` lists the rules with `source: "skill"` and the skill name;
  `permission.evaluated` carries the reason `SkillPreApproval(<skill>)` and the rule's id.

See `docs/extensions/skills.md`.
