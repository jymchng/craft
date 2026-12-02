# Agent Skills

> Crate: `craft-skills`. Adapters: `craft-daemon::adapters::SkillsAdapter`. Decision: ADR 0016.
> Related: `docs/extensions/skills-hook.md` (the runtime contract), PRD 01 §13.3,
> `docs/api/requests.md` (`skill.list`, `turn.start`).

Craft reads skills in the open **Agent Skills** format, so skills installed with the `skills`
CLI (`npx skills`) simply appear in Craft. Craft has **no package manager of its own**: install,
update and remove skills with the CLI; Craft discovers, validates, verifies and uses them.

## Installing skills

```bash
# Into the current project (.agents/skills/<name>/, recorded in skills-lock.json):
npx skills add <source> -a universal
# For every project of this user (lands in ~/.agents/skills/<name>/ with skills@1.9.1,
# although the CLI docs name ~/.config/agents/skills/; Craft reads both):
npx skills add <source> -a universal -g
```

`<source>` is anything the CLI accepts (GitHub shorthand `owner/repo`, a URL, a local path).
Skills installed for other harnesses that share the `.agents/skills/` project directory (Codex,
Cursor, Zed, ...) and skills installed for Claude Code (`.claude/skills/`) are found as well.

## Format

A skill is a directory with a `SKILL.md`: YAML front matter between `---` lines, then Markdown
instructions. Optional `references/`, `scripts/` and `assets/` folders hold material the agent
reads on demand.

| Front-matter field | Handling |
|---|---|
| `name` | **required**; 1 to 64 characters of `a-z`, `0-9`, `-`; no leading, trailing or doubled `-` |
| `description` | **required**, non-empty; over 1024 characters is a warning (the catalog shows 512) |
| `license`, `compatibility`, `argument-hint` | optional strings (`argument-hint` is shown by clients) |
| `allowed-tools` | optional string (space or comma separated; `Bash(git add:*)` kept whole) or list; the listed tools are **pre-approved** while the skill is active (see below) |
| `disable-model-invocation` | `true` keeps the skill out of the model's catalog; only the user activates it |
| `metadata` | optional map, preserved; `metadata.internal` (`true`, `"true"`, `"1"`) hides the skill unless internal skills are enabled |
| anything else | preserved verbatim (`SkillManifest::extra_fields`) |

A `name` that differs from the directory name is a warning; the skill is registered under its
`name` (as the CLI and the lock file do). The YAML parser is `serde-saphyr` (safe Rust,
panic-free) with a budget against alias bombs and deep nesting; duplicate keys are errors.

## Discovery

Locations, highest precedence first:

| # | Location | Provenance |
|---|---|---|
| 1 | `<workspace>/.agents/skills/` | project |
| 2 | each extra project directory, in order (default `<workspace>/.claude/skills/`; can be switched off) | project |
| 3 | `~/.agents/skills/` (where `npx skills add -g` installs for `universal` and the other `.agents/skills` agents) | user |
| 4 | `$XDG_CONFIG_HOME/agents/skills/` (default `~/.config/agents/skills/`, the documented global path) | user |
| 5 | `$CLAUDE_CONFIG_DIR/skills/` (default `~/.claude/skills/`, the `claude-code` global target) | user |
| 6 | built-in skills | builtin |

Behaviour observed with `skills@1.9.1` is recorded in `docs/research/skills-cli-study.md`.

* Each location is walked **at most three levels deep** (`<root>/<name>/`,
  `<root>/<category>/<name>/`, `<root>/<c1>/<c2>/<name>/`), entries in byte order, level by level:
  the result never depends on directory iteration order.
* A directory containing `SKILL.md` is a skill and is not descended into, so a `SKILL.md` nested
  inside a skill (for example in its examples) is never a separate skill.
* Entries starting with `.` are skipped.
* **Duplicates by real path:** `-a claude-code -a universal` writes a real copy to
  `.agents/skills/<name>` and a relative symlink `.claude/skills/<name>` to it. Skill
  directories are identified by their canonical path, so the same directory reached twice is
  loaded once (an `info` `duplicate_directory` problem), not reported as a name collision.
* Skills are keyed by their front-matter `name`; the directory name is kept for diagnostics.
* **Name collisions:** the first skill in precedence order wins; the others are reported as
  shadowed (`skill.list` `shadowed`). In an **untrusted** workspace the trusted sources win
  instead (user, built-in, then project), so a repository cannot hijack the name of a skill the
  user installed.
* **Symlinks** (the CLI may link agent directories to a canonical copy) are followed. Directories
  are identified by their canonical path: a loop or a second link to the same directory is
  skipped. For project locations the location and every followed link must resolve **inside the
  workspace**; user locations may link anywhere. Broken links are reported. `SKILL.md` must
  resolve inside its own skill directory.
* Project skills are read from the workspace's working directory on the daemon's host file
  system.

No file watching and no background work: locations are scanned on first use, on every
`skill.list` (so newly installed skills appear), and when a turn names a skill the registry does
not know yet (one rescan).

## Trust

Project skills come from the repository and may be hostile. The trust decision belongs to the
operator, never to repository content:

| | Listed in `skill.list` | Model catalog | Agent-profile skills | User activation for a turn |
|---|---|---|---|---|
| user / built-in skill | yes (`trusted: true`) | yes | yes | yes |
| project skill, trusted workspace | yes (`trusted: true`) | yes | yes | yes |
| project skill, untrusted workspace | yes (`trusted: false`) | **no** | **no** | yes (the user's explicit decision) |

The daemon trusts no workspace by default; `craft-daemon --trust-project-skills` trusts every
workspace. Embedders pass a `SkillTrust` (`UntrustedProjects`, `AllProjects`,
`Workspaces(set)`).

## Integrity (lock state)

Two lock files are read, never written:

| Lock | Location | Format | Applies to |
|---|---|---|---|
| project | `<workspace>/skills-lock.json` | version 2, `computedHash` | project skills |
| user level | `$XDG_STATE_HOME/skills/.skill-lock.json`, else `~/.agents/.skill-lock.json` | version 3, `skillFolderHash` | user skills |

Craft computes the CLI's hash (README "Lock File Content Hash", cross-checked against the CLI in
`docs/research/skills-cli-study.md` section 4 and tested with its edge-case vector): every file of the
skill folder except entries named `metadata.json` (file or directory) and the `.git`,
`__pycache__`, `__pypackages__` directories; a symlink counts as its target under the link's name
when the target is inside the skill (broken, looping and escaping links are skipped); CRLF to LF
for files without a NUL byte (a lone CR is kept); paths sorted by UTF-8 bytes; `path NUL length
NUL content` into one SHA-256; lowercase hex. A skill with a non-UTF-8 file name cannot be hashed.

`skill.list` reports the state in the CLI's vocabulary:

| `integrity` | Meaning |
|---|---|
| `tracked` | the files match the lock |
| `modified` | the files changed since installation; the skill **stays available** and an `integrity_mismatch` warning is reported (policy `IntegrityPolicy::Warn`, the default), or it is unavailable (`Enforce`) |
| `untracked` | not in a lock (no entry, or no lock file) |
| `unverifiable` | the entry cannot be checked (version 1 lock, empty hash, unreadable or non-UTF-8 files) |
| `pending` | there is a lock entry but the files have not been hashed yet |

Lock entries without an installed skill are listed in `missing`. The lock's `source` and
`sourceType` are shown (`lock_source`, `lock_source_type`); Craft never fetches a source. A
matching hash means "unchanged since the CLI wrote the lock", not "reviewed".

**Hashing is lazy and off the prompt path.** Scanning never hashes. `skill.list` (on a blocking
thread) hashes the skills that are `pending` and caches each result by
`(canonical directory, newest mtime, total size, file count)`; a changed file makes the skill
`pending` again. The `modified` state (and, under `Enforce`, unavailability) therefore applies
once a skill has been verified: a skill that has never been listed since it changed is used with
state `pending`. Prompt building only consults the
cache (one skill in the study was 25 MB and 949 files).

Fix a mismatch with `npx skills install` (restore) or `npx skills update`.

## How skills reach the model (progressive disclosure)

1. **Catalog** (always on, at most 12 KiB): name, provenance, description and `SKILL.md` path of
   every available, trusted skill that is not activated and not `disable-model-invocation`,
   sorted by name. The model may read a `SKILL.md` it finds relevant with its file tools (subject
   to permissions) or suggest that the user activates the skill.
2. **Activated skills**: the full `SKILL.md` body, only for skills the user activated for the
   turn (`turn.start` `skills: [{name, arguments?}]`) and trusted skills listed in the agent
   profile (`AgentProfile.skills`). Arguments are appended to the skill's block.
3. **Never auto-loaded**: reference files, scripts and assets. Craft never executes a bundled
   script; the agent may run one through its normal shell tool, with the normal approvals.

Skill text is context, never authority. Each body is wrapped in a delimited
`<skill-instructions>` block (a closing tag inside the body is escaped) that states its origin
and that it cannot change permissions, under the engine's "user-authored, untrusted" header. The
tool list, allow-lists and approvals are decided by the agent profile, the session and the
permission broker, which never read prompt text.

### `allowed-tools` pre-approves (Claude Code semantics)

While a turn that activates a skill runs, the tools the skill lists in `allowed-tools` run
**without an approval prompt**. The turn's tools do not change: every tool the agent profile and
the session offer stays available, and a tool the skill does not list asks as usual.

| Rule | Behaviour |
|---|---|
| Which skills | The skills the turn activates: the ones the user activated for the turn, and the agent profile's trusted skills. An untrusted project skill pre-approves only when the user explicitly activated it for the turn. |
| Lifetime | The turn. The pre-approval applies to tool calls of that turn while it executes (also after an approval wait or a resume) and ends when the turn ends; the next turn has none unless it activates the skill again. |
| Precedence | It replaces only the prompt the **default** policy would cause. A `deny` rule wins, an explicit `ask` rule still asks, a default policy of `deny` stays `deny`. |
| Permission mode | Applies afterwards: `plan` mode still denies every mutation. |
| Paths | Never allows a path outside the workspace (that still asks). |
| Shell | Each simple command of a line is matched on its own; constructs that cannot be matched safely (substitutions, redirections) still ask. |

Entries are mapped to Craft tools (`craft_permissions::preapproval`):

| Entry | Craft tools | Target |
|---|---|---|
| `Bash` | `shell_run`, `shell_bg_start`, `shell_bg_logs`, `shell_bg_stop` | any |
| `Bash(git add:*)` | `shell_run`, `shell_bg_start` | commands starting with `git add` (pattern `git add *`) |
| `Bash(npm test)` | `shell_run`, `shell_bg_start` | exactly `npm test` (a Craft command pattern) |
| `Read`, `Write`, `Edit` / `MultiEdit`, `Glob`, `Grep`, `LS` | `fs_read`, `fs_write`, `fs_edit`, `fs_glob`, `fs_grep`, `fs_list` | any path in the workspace |
| `Read(src/**)` and the other file tools | as above | workspace-relative path pattern (`./x`, `/x` and `x` are relative; `//x` is absolute) |
| `WebFetch`, `WebFetch(domain:docs.rs)` | `http_fetch` | any host, or that host |
| a Craft tool id (`fs_read`, `git_status`, an MCP tool id) | that tool | any |
| a tool glob (`mcp__github__*`) | the matching tools | any |

Other entries (an unknown `Tool(...)` specifier, a bare `*`, a pattern with `;` or a
substitution, `~` paths) are ignored and logged (`allowed-tools entry ignored`).

**Auditing.** The pre-approvals are computed by the control plane from the turn's activated
skills (`SkillPreApprovals` in `craft-daemon`) and evaluated by the permission broker:

* `permission.list_policies` lists them while the turn executes, with `source: "skill"`, `skill`
  (the skill name), `scope: "session"`, the tool and the pattern, and a `reason` such as
  ``skill `git-helper`: allowed-tools `Bash(git status:*)` ``.
* A call they allow emits `permission.evaluated` with outcome `allowed`, the pre-approval's
  `policy_id` and `reason` `SkillPreApproval(<skill>)`; the audit record names the same policy.
* Workers: a worker process's broker reads them from the daemon over the worker channel
  (`policy_pre_approvals`), for its assigned sessions only.

## Limits

| Limit | Default |
|---|---|
| `SKILL.md` size | 256 KiB |
| front matter | 32 KiB |
| body | 224 KiB |
| files per skill (hash inventory) | 5000 |
| total size per skill | 64 MiB |
| directory depth inside a skill | 16 |
| entries read per directory / skills per location | 4096 / 512 |
| `skills-lock.json` | 4 MiB |
| catalog snippet | 12 KiB, descriptions cut at 512 characters |
| cached workspaces | 64 (least recently used dropped) |
| skills activated per turn / argument text | 16 / 4 KiB |

A skill over a limit is listed as unavailable with the reason. The context engine additionally
caps each snippet (`snippet_max_bytes`, default 16 KiB; a cut body says where the full file is).

## Protocol

* `skill.list` (`CatalogScopeParams`: `session_id` or `workspace_id` selects the workspace) returns
  `items` (`SkillInfo` with `scope`, `trusted`, `available`, `problem`, `integrity`,
  `argument_hint`, `allowed_tools`, `user_invocable_only`, `path`, `size_bytes`, `lock_source`,
  `lock_source_type`), `shadowed`, `missing`, `problems` and `workspace_trusted`. It rescans and
  verifies pending lock hashes.
* Descriptions and argument hints are sanitized (terminal escape sequences and control
  characters removed, whitespace collapsed) before they are listed or put into a prompt.
* `turn.start` accepts `skills: [{name, arguments?}]` (at most 16, no duplicates). The activation
  is stored on the turn, so a resumed turn uses the same skills. Unknown or unavailable names are
  logged and ignored.

## What Craft does not do

* No installing, updating or removing skills (use `npx skills`), no network access for skills,
  never shelling out to `npx skills`, never writing `skills-lock.json` or `.skill-lock.json`.
* No file watching; no automatic reloads in the background.
* No execution of bundled scripts by Craft itself.
* No standing permissions from skills: `allowed-tools` pre-approves only for the turn that
  activates the skill, never creates a grant, and never overrides a deny rule or the permission
  mode.
* No plugin-manifest discovery (`.claude-plugin/*.json`) and no `skills.sh.json` custom paths.
* Remote executors: project skills are read on the daemon's host only.
