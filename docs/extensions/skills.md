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
# For every project of this user (~/.config/agents/skills/<name>/):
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
| `allowed-tools` | optional string (space or comma separated; `Bash(git add:*)` kept whole) or list; **can only narrow** a turn's tools |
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
| 3 | `$XDG_CONFIG_HOME/agents/skills/` (default `~/.config/agents/skills/`) | user |
| 4 | `~/.agents/skills/` | user |
| 5 | built-in skills | builtin |

* Each location is walked **at most three levels deep** (`<root>/<name>/`,
  `<root>/<category>/<name>/`, `<root>/<c1>/<c2>/<name>/`), entries in byte order, level by level:
  the result never depends on directory iteration order.
* A directory containing `SKILL.md` is a skill and is not descended into, so a `SKILL.md` nested
  inside a skill (for example in its examples) is never a separate skill.
* Entries starting with `.` are skipped.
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

## Integrity

`skills-lock.json` (version 2) at the workspace root records a `computedHash` per project skill.
Craft computes the same hash (the algorithm of the CLI README, "Lock File Content Hash": all files
except `metadata.json` and the `.git`, `__pycache__`, `__pypackages__` folders; symlinks count as
their target when it is inside the skill; CRLF to LF for text files; paths sorted by UTF-8 bytes;
`path NUL length NUL content` into one SHA-256; lowercase hex) and reports:

| `integrity` | Meaning |
|---|---|
| `verified` | the files match the lock |
| `mismatch` | the files changed since installation; **the skill is unavailable** (policy `IntegrityPolicy::Enforce`, the default) or available with a warning (`Warn`) |
| `no_lock_entry` | there is a lock file but no entry for the skill |
| `no_lock_file` | no lock file applies (none in the workspace, or a user-level skill) |
| `unverified` | the entry cannot be checked (version 1 lock, empty hash, unreadable files) |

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

**`allowed-tools` only narrows.** When activated skills declare `allowed-tools`, the turn's tools
become the intersection of what the profile and session allow with the declared names (an entry
like `Bash(git:*)` counts as `Bash`). A declaration that names none of the allowed tools (a skill
written for another harness, for example `Read Grep`) is ignored. It never adds a tool or
pre-approves anything.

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
  `argument_hint`, `allowed_tools`, `user_invocable_only`, `path`, `size_bytes`), `shadowed`,
  `problems` and `workspace_trusted`. It rescans.
* `turn.start` accepts `skills: [{name, arguments?}]` (at most 16, no duplicates). The activation
  is stored on the turn, so a resumed turn uses the same skills. Unknown or unavailable names are
  logged and ignored.

## What Craft does not do

* No installing, updating or removing skills (use `npx skills`), no network access for skills.
* No file watching; no automatic reloads in the background.
* No execution of bundled scripts by Craft itself.
* No permissions from skills: `allowed-tools` never widens or pre-approves.
* No plugin-manifest discovery (`.claude-plugin/*.json`) and no `skills.sh.json` custom paths.
* Remote executors: project skills are read on the daemon's host only.
