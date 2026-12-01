# Study: the `npx skills` CLI and the owner's skills, hands-on

Research snapshot: 2026-12-01. Scope: verify, by running it, the facts that `craft-skills`
(discovery of `.agents/skills/` and global directories, `SKILL.md` parsing, `skills-lock.json` v2
hash verification, `skill.list`) relies on, and try installing the six skills in `~/ai-skills`
"on craft". Documentation only: no craft source was changed.

Evidence tags used throughout:

- **Observed**: I ran it in the sandbox and saw the result (transcript under
  `docs/research/skills-cli/`).
- **Source**: read in the unpacked package (`dist/cli.mjs`, `dist/_chunks/remove.mjs`), not run.
- **Documented**: stated in the package docs only (`README.md`, `docs/*.md`), neither run nor
  confirmed in source.

All evidence files are in `docs/research/skills-cli/` (index in section 7). Paths in them are
scrubbed: `$STUDY` is the scratch directory, `$SANDBOX_HOME` the isolated home, `$AI_SKILLS` the
owner's repository (never written to).

## Summary of findings

1. **The six skills install cleanly.** `skills add <copy> --full-depth --skill '*' -a universal`
   installs all six into `.agents/skills/<name>/`. Without `--full-depth` only five are found,
   because `github-workflows/std/SKILL.md` is two levels below the source root.
2. **Where things land.** Universal (and any single-target install) is a plain **copy**, not a
   symlink. Symlinks appear only when two or more targets use different skill directories: then
   `.agents/skills/<name>/` is the real copy and `.claude/skills/<name>` is a relative directory
   symlink to it. A claude-code-only install writes real copies to `.claude/skills/` and creates no
   `.agents/` at all. This contradicts the package docs, which call symlink the default.
3. **Global universal installs go to `~/.agents/skills/`**, not `~/.config/agents/skills/` as
   `docs/agents.md` states for `universal`/`amp`/`replit`. `~/.config/agents` was never created.
   `craft-skills` should read both.
4. **The lock hash algorithm in the README is exact.** My independent Python implementation
   reproduces the three README test vectors, all six `computedHash` values the CLI wrote (in both
   `.agents/skills` and `.claude/skills` installs, and the global lock), the five hashes in the
   owner's pre-existing lock (four against the source tree, the fifth against the older installed
   copy), and a synthetic 30-file edge-case skill (CRLF, NUL files, symlinks, excluded names,
   ordering). Ten deliberately wrong variants of the algorithm all fail to reproduce it.
5. **`check` and `update` do nothing for local sources** (`Local path` is a skip reason).
   Re-running `add` or `experimental_install` is the only refresh for them.
6. **The hash is drift detection, not authentication.** The lock lives next to the skills it
   describes; anyone who can edit one can edit the other. It detects accidental or unreviewed
   change, not a malicious writer.
7. **Telemetry is not purely install-time.** With telemetry enabled, `check`, `update` and
   `remove` each send one request to `https://www.skills.sh/tele/t` even for local sources. With
   `DISABLE_TELEMETRY=1` or `DO_NOT_TRACK=1` there were zero outbound attempts across a full local
   lifecycle (measured with a network guard).
8. **Isolation matters.** The CLI auto-detects a host coding agent from the environment and then
   forces `--yes` and a target agent. The study ran under `env -i` for that reason.

## 1. Method and versions

| Item | Value |
|---|---|
| CLI | `skills@1.9.1` (Vercel Labs, MIT), fetched by `npx --yes skills@1.9.1` into an isolated npm cache |
| Same bits as the source I read | `dist/cli.mjs` sha256 `c04895099b138c0db199eb7363ff0c49c09edea71d0f6cf02085fddd16c4ab82`, `dist/_chunks/remove.mjs` sha256 `3b91af81f52dfe2220c060ee6a69db1ee3db8d7e0f4a8e2186a1eabdce37a1e1`; identical in the npx cache and in the separately unpacked package |
| Node | v25.9.0 (package requires >= 22.20) |
| npm / npx | 10.5.0 (from a Node 21 install, run on the Node 25 binary) |
| Host | Linux 7.0.0-38-generic |
| Date | 2026-12-01 |

### Isolation

Everything ran through `docs/research/skills-cli/scripts/sk.sh`, which uses `env -i` so that no
inherited variable leaks in, then sets:

- `HOME`, `XDG_CONFIG_HOME`, `XDG_STATE_HOME`, `XDG_DATA_HOME`, `XDG_CACHE_HOME`, `TMPDIR` under
  `$SANDBOX_HOME`;
- `CLAUDE_CONFIG_DIR` and `CODEX_HOME` under the sandbox (the CLI reads both to locate agent
  directories, and they would otherwise point at real configuration);
- `npm_config_cache` and `npm_config_prefix` under the sandbox;
- `DISABLE_TELEMETRY=1`, `DO_NOT_TRACK=1`, `NO_COLOR=1`, empty git config.

The working directory was always a throwaway project (`git init`, one README) under `$STUDY`.
Why `env -i` and not just overriding `HOME`: `detectAgent()` (`_chunks/remove.mjs:3579`) inspects the
environment for a running agent (Claude Code, Codex, Cursor, ...). If it finds one, `add` sets
`yes = true` and selects that agent's target by itself (`remove.mjs:6880-6887`), and `remove`
becomes non-interactive. A study run from inside a coding agent would otherwise test a different
code path from the one a user at a terminal gets.

Source of truth for what the CLI reads from the environment (`Source`): `DISABLE_TELEMETRY`,
`DO_NOT_TRACK`, `XDG_CONFIG_HOME` (via `xdg-basedir`), `XDG_STATE_HOME`, `CLAUDE_CONFIG_DIR`,
`CODEX_HOME`, `VIBE_HOME`, `HERMES_HOME`, `AUTOHAND_HOME`, `GROK_HOME`, `SARVAM_HOME`,
`REASONIX_HOME`, `APPDATA`, `FLATPAK_XDG_CONFIG_HOME`, `INSTALL_INTERNAL_SKILLS`, `SKILLS_API_URL`,
`SKILLS_DOWNLOAD_URL`, `SKILLS_CLONE_CONCURRENCY`, `SKILLS_CLONE_TIMEOUT_MS`, `SKILLS_DEBUG`,
`GITHUB_TOKEN`, `GH_TOKEN`, `GH_HOST`, `GIT_SSH_COMMAND`, and the CI variables (`CI`,
`GITHUB_ACTIONS`, ...) that flip `--frozen-lockfile` on by default.

### Inputs

`/root/ai-skills` is a git repository holding five top-level skills plus
`github-workflows/std/`, and its own `.agents/skills/` and `skills-lock.json` (from an earlier
`skills add .`). It was copied (tar, excluding VCS metadata, nested agent worktrees and agent
caches) to `$STUDY/ai-skills-copy` (3210 files, 65 MB) and only the copy was used. The skills are
therefore six: `project-website`, `python-project`, `typescript-application`,
`vulnerabilities-scan`, `webapp-project`, and `std` (in `github-workflows/std/`).

### Network and write discipline

- The only network access outside the package itself was `npx` fetching the CLI from npm, once,
  into the sandbox cache. Nothing was added from any registry, git host or URL; every `add` source
  was a local path.
- `find` was not run (it queries `skills.sh`); `experimental_sync` was not run (needs a project
  with npm dependencies); `use -a <agent>` was not run (it would launch an agent binary).
- A separate guard run (`scripts/netguard.mjs`, preloaded with `NODE_OPTIONS=--import`, `npm`
  offline) blocked and logged every `fetch` and socket connect during a full local lifecycle. See
  section 3.9.
- `/root/ai-skills`, `~/.agents`, `~/.config/agents`, `~/.codex`, `~/.config/opencode` and the
  craft repository's `.agents/` directory were not written. Fingerprints are in
  `mtimes/before.txt` and `mtimes/after.txt`: the recursive `(path, mtime, size, type)` digest of
  all 90,561 entries under the owner's repository and of `~/.agents` are identical before and
  after; `~/.config/agents` does not exist before or after; `~/.codex` and
  `~/.config/opencode` mtimes are unchanged. The one difference is `~/.claude`'s directory mtime,
  which belongs to the live Claude Code session running this study (the sandbox set
  `CLAUDE_CONFIG_DIR` away from it).

## 2. CLI reference

Aliases and flags from `skills --help` (Observed) and `parseCliArgs` tables (Source). "Writes"
lists every path a command can write when run with a local source; a git or URL source also uses a
temp directory. Paths are relative to the project directory unless prefixed `~` (the sandbox home
in this study; `$HOME` for a user).

| Command | Flags | Effect | Where it writes | Evidence |
|---|---|---|---|---|
| `add <source>` (alias `a`; `install`/`i` with a source) | `-g/--global`, `-a/--agent <names>` (`'*'` = all 79 targets), `-s/--skill <names>` (`'*'` = all), `-l/--list`, `-y/--yes`, `--copy`, `--rename <name>`, `--metadata <json>`, `--subagent <names>`, `--all`, `--full-depth`, `--json` | Discovers `SKILL.md` folders in the source, copies each into the target agents' skill directories, records a lock entry. `--list` only prints. `--json` needs `-y`, prints a result array. | Project: `.agents/skills/<name>/` (universal target, or canonical copy in symlink mode); `<agent skillsDir>/<name>` (real copy or relative symlink); `skills-lock.json` plus a transient `skills-lock.json.lock` mutex and `*.tmp` file. Global (`-g`): `~/.agents/skills/<name>/` for `.agents/skills` agents, or the agent's own global dir (`$CLAUDE_CONFIG_DIR/skills`, ...); global lock `$XDG_STATE_HOME/skills/.skill-lock.json` or `~/.agents/.skill-lock.json`. | Observed (local source; universal, claude-code, both, `--copy`, `--json`, `-g`); Source for git, URL, Notion, well-known and archive sources |
| `list` (alias `ls`) | `-g`, `-a <names>`, `--json` | Lists installed skills with their agents, lock source and status `tracked` / `modified` / `untracked` / `missing`. Project scope recomputes each locked skill's hash. | Nothing | Observed |
| `check` | `-g`/`-p`/`-y` accepted as for `update` | Compares lock entries with their source. Local and plain-git entries are skipped (`Local path`, `Git URL`). | Nothing, but sends a telemetry event when telemetry is on | Observed (local), Source (github path uses the GitHub API) |
| `update [skills...]` (alias `upgrade`) | `-g`, `-p`, `-y` | Reinstalls skills whose upstream changed. Skips `local` and `node_modules` entries. | Skill dirs and lock, for non-local sources only | Observed (local: "No project skills to update"), Source |
| `remove [skills...]` (aliases `rm`, `r`) | `-g`, `-a`, `-s`, `-y`, `--all` (implies `-y`) | Deletes the named skills from every agent directory (or `-a` subset) and drops the lock entry. | Deletes under `.agents/skills/`, every agent skillsDir, global dirs with `-g`; rewrites the lock | Observed |
| `init [name]` | none | Writes a `SKILL.md` template: `./<name>/SKILL.md`, or `./SKILL.md` without a name. | `<name>/SKILL.md` | Observed |
| `use <source>[@<skill>]` | `-s`, `-a <claude-code\|codex\|sarvam-code>`, `--full-depth` | Prints a prompt containing the `SKILL.md` and the path of a temp copy of the skill; with `-a` launches that agent binary with the prompt. | `$TMPDIR/skills-use-*/<name>/`, never cleaned up | Observed (print mode); Source for `-a` (spawns `claude` / `codex`) |
| `find [query]` (aliases `search`, `f`, `s`) | `--owner <owner>` | Interactive or keyword search against `https://skills.sh` (`SKILLS_API_URL`). | Nothing | Source only; deliberately not run |
| `experimental_install` (aliases `install`, `i` with no source) | `-a`, `--dry-run`, `--frozen-lockfile`, `--no-frozen-lockfile`, `--force` | Restores every skill recorded in `skills-lock.json`: skips ones whose on-disk hash matches, reinstalls modified or missing ones from the recorded source, links agents. Frozen mode (default when `CI` is set) fails instead of rewriting the lock. | Skill dirs, agent links, lock | Observed (local) |
| `experimental_sync` (alias `sync`) | `-a`, `-y`, `--dry-run`, `--copy`, `--no-cleanup`, `--no-remote`, `--include`, `--exclude`, `-r`, `--frozen-lockfile`, `--no-frozen-lockfile` | Links skills shipped inside npm dependencies (`node_modules`) and `package.json` `skills` fields into agent directories. | `.agents/skills/` links, lock | Documented (`docs/commands.md`) and Source; not run |
| `--help`, `-h`, `--version`, `-v` | | Help text; version `1.9.1` | Nothing | Observed |

Notes that matter for tooling:

- **Exit status is unreliable for failures.** Installing a skill whose folder contains a file name
  that is not valid UTF-8 printed `Failed to install 1` and left no lock entry, yet the process
  exited 0 (`transcripts/32-add-edge2.txt`). `experimental_install --frozen-lockfile` against a
  tampered lock did exit 1 (`transcripts/42-frozen-tampered-real.txt`). Treat `--json` output, not
  the exit code, as the result.
- **Telemetry gating** (`Source`, `remove.mjs:3493`): any non-empty value of `DISABLE_TELEMETRY` or
  `DO_NOT_TRACK` disables it, including `0`.
- **Targets.** `universal` is a pseudo-agent that means "write only the canonical
  `.agents/skills/`". It is hidden from the interactive picker. Agents with `skillsDir` equal to
  `.agents/skills` (codex, cline, cursor, gemini-cli, github-copilot, amp, ...) all share that one
  directory; the rest each have their own (`.claude/skills`, `.opencode/skills`, ...). The full
  table is in `docs/agents.md` of the package.
- **Mode default** (`Source`, `defaultInstallMode`, `remove.mjs:5668`): `copy` when every target
  resolves to the same skills directory, otherwise `symlink`. `--copy` forces copy everywhere, and
  then the lock entry carries `"installMode": "copy"`.

## 3. Hands-on log

Every block is a trimmed excerpt; the full cleaned transcript is named in each heading.
`<copy>` is `$STUDY/ai-skills-copy`. All commands ran as
`npx --yes skills@1.9.1 <args>` through `scripts/sk.sh` (section 1).

### 3.1 Discovery: five skills, or six with `--full-depth` (`transcripts/01-*`)

```
$ skills add <copy> --list
  project-website / python-project / typescript-application / vulnerabilities-scan / webapp-project
$ skills add <copy> --list --full-depth
  ... the same five, plus: std
```

What happened and why (`Source`, `discoverSkills`, `remove.mjs:2713`):

1. If the source root has a `SKILL.md` it is the one skill (unless `--full-depth`).
2. Otherwise the CLI scans, one or three levels deep, these "priority" directories under the
   source: the root, `skills/`, `skills/.curated`, `skills/.experimental`, `skills/.system`, every
   agent project skills directory (`.agents/skills`, `.claude/skills`, `.opencode/skills`, ...),
   directories named by a `skills.sh` config, and plugin manifests. A directory containing
   `SKILL.md` is a skill and is not descended into.
3. Only if that finds nothing, or `--full-depth` is set, does it walk the whole tree (depth 5,
   skipping `node_modules`, `.git`, `dist`, `build`, `__pycache__`).
4. A skill whose name is already seen is dropped (first wins); duplicates are also detected by the
   real path of `SKILL.md`.

`github-workflows/std/SKILL.md` sits two levels below the root, outside every priority directory,
so it needs `--full-depth` (or `-s std`, which retries with full depth when the requested name is
missing: `resolveSkills`, `remove.mjs:6324`).

The copy's own `.agents/skills/*` (five older installs) did not show up as duplicates: because the
source contains a `skills-lock.json` that names them, `isInstalledProjectSkill` filters out skills
found under agent directories whose names are in the source's own lock.

Full-depth scanning also reached
`python-project/template/skills/{{project_name}}/SKILL.md`, a template whose frontmatter is not a
valid skill (the unquoted `{{project_name}}` parses as a YAML map). It was skipped; the only visible
trace is a Node `Keys with collection values will be stringified` warning.

### 3.2 (a) Universal project install (`transcripts/02-add-universal.txt`)

```
$ skills add <copy> --full-depth --skill '*' -a universal -y
  Installation Summary:  ./.agents/skills/<name>   universal: Universal      (x6)
  Installed 6 skills:    <name> (copied) -> ./.agents/skills/<name>           (x6)
```

Result (`trees/universal-only.txt`, `survey/install-file-counts.txt`):

```
d ./.agents/skills/{project-website,python-project,std,typescript-application,vulnerabilities-scan,webapp-project}
f ./skills-lock.json
```

- Six real directories, no symlinks, no `.claude/`, no other directory created.
- Files copied byte for byte with permission bits kept (`chmod(dest, src.mode & 0o777)`), symlinks
  dereferenced. `vulnerabilities-scan`: 1015 source files, 949 installed (the 66 missing are the
  four `__pycache__` trees); the other five have identical counts. File count and sizes of the six
  are in `survey/skills-structure.txt`.
- `std` installs as `.agents/skills/std/`: the install directory is the sanitized frontmatter
  `name` (`sanitizeName`: lower-case, runs of anything outside `[a-z0-9._]` become `-`, leading and
  trailing `.`/`-` stripped, 255 max), not the source folder name.

`skills-lock.json` written next to the project (`locks/project-universal.skills-lock.json`):

```json
{
  "version": 2,
  "skills": {
    "project-website": {
      "source": "../ai-skills-copy",
      "sourceType": "local",
      "computedHash": "60a532f144fd98558451dae5d70524a32a82d301a7ad69b7593e13ad99eafd2f"
    },
    "...": "five more entries with the same three keys"
  }
}
```

All six entries (identical `source` and `sourceType`; full file in
`locks/project-universal.skills-lock.json`):

| Skill | `computedHash` |
|---|---|
| project-website | `60a532f144fd98558451dae5d70524a32a82d301a7ad69b7593e13ad99eafd2f` |
| python-project | `cc40317d1aefe9d8be605f53c005ac2e1504fc3178229879bbaadb318a9d1863` |
| std | `b92c406c46844c0c63b0de39cc862528e460ffbdf027b940132ad686d3dff0ff` |
| typescript-application | `b5a253c0ffedbc3549727d1c1a8f11debf1b790270563a08768043948da69c6e` |
| vulnerabilities-scan | `e8c2ac64d012eaf9bdc8554505a2c323a3eaae41aa8e28bb4cde9228fdecf26c` |
| webapp-project | `c077074b3e87fede3e026f32f2610d387c2b1604f3a54e3a9bfc073bd5ff7124` |

Lock facts (`Observed` unless noted):

- Keys are sorted; the file is rewritten atomically (temp file plus rename) under a `.lock` mutex
  file (`Source`).
- For a local source `source` is stored relative to the lock's directory (`../ai-skills-copy`);
  `readLocalLock` resolves it back to an absolute path when reading (`Source`, `remove.mjs:2394`).
  A source outside the project therefore yields a machine-specific lock.
- There is **no `skillPath`** for local entries, so a nested skill such as `std` is re-found by
  name on restore.
- `computedHash` is computed over the **source** folder (`sourceSkillHash`, `remove.mjs:6806`), not
  over what was written. For a faithful copy the two agree (section 4); with `--rename` the hash
  covers the rewritten `SKILL.md`.
- `installMode: "copy"` appears only when copy mode was requested explicitly with `--copy`
  (`transcripts/33-add-json.txt`), not when it was the default.
- Entries written by an older CLI (`version: 1`) are migrated on read: kept only if the legacy hash
  still matches the installed folder, else the hash is empty and the skill reads as modified
  (`Source`).

### 3.3 list, check, update on that project (`transcripts/04-*`, `05-*`, `06-*`)

```
$ skills list
Project Skills
std   ./.agents/skills/std
  Agents: not linked  Source: $STUDY/ai-skills-copy
...
$ skills check            ->  Checking for skill updates...  No project skills to update.
$ skills update -p -y     ->  Checking for skill updates...  No project skills to update.
```

- `list` prints `Agents: not linked` for a universal-only install: no *named* agent has a link.
  `list --json` (`transcripts/04b-list-json.txt`) gives `name, path, scope, agents[], source,
  sourceUrl, sourceType, renamedFrom, status`; `status` is one of `tracked`, `modified`,
  `untracked`, `missing`.
- `check` and `update` skip every `sourceType: "local"` entry (`getProjectSkillsForUpdate`,
  `cli.mjs:1723`). For global scope they instead list the skills as "cannot be checked
  automatically (Local path)" with the advice `npx skills add <path> -g -y`
  (`transcripts/23-*`, `24-*`).
- `list` marks skills by name through the lock but also finds ones the lock does not know:
  a hand-made `.agents/skills/handmade/SKILL.md` and a symlinked skill directory
  (`.agents/skills/linked -> ../../real-elsewhere/linked`) both appeared as `untracked`, and the
  symlinked one is listed under its frontmatter `name` (`linked-skill`), with the folder name only
  in `path` (`transcripts/36-list-untracked.txt`).

### 3.4 Drift, restore and frozen mode (`transcripts/07-*`..`10-*`, `41-*`..`43-*`)

1. Appended one line to the installed `std/SKILL.md`. `list` then printed
   `std ... modified (differs from the lock)`. My own script computed a different hash for exactly
   that skill and the locked hash for the other five.
2. `experimental_install -a universal --dry-run`: "5 skills already installed (use --force to
   reinstall); std does not match skills-lock.json; would restore the locked version".
3. `experimental_install -a universal`: restored `std` from the recorded local source; the edit was
   gone and the hash matched again. "Already installed" is decided by hash, not by existence.
4. Tampered the lock (`std.computedHash` set to 64 zeros), then
   `experimental_install --frozen-lockfile --force`: fails with "Cannot install with
   --frozen-lockfile because skills-lock.json is not up to date: std has changed since
   skills-lock.json was written", exit 1, and the failure applies to every skill from the same
   source (all six reported failed) because they are restored as one group.

### 3.5 (b) Agent-specific install: `claude-code` (`transcripts/11-*`, `14-*`, `33-*`)

**claude-code alone** (`trees/claude-code-only.txt`):

```
$ skills add <copy> --full-depth --skill '*' -a claude-code -y
d ./.claude/skills/{project-website,python-project,std,typescript-application,vulnerabilities-scan,webapp-project}
f ./skills-lock.json          # no .agents/ directory at all
```

Six real directories under `.claude/skills/`; lock entries identical to the universal run (the
hash is of the source). `list` shows `Agents: Claude Code` and the path `./.claude/skills/<name>`.
Claude Code creates its project skills directory by default (`createProjectSkillsDirByDefault`);
most other non-universal agents are skipped when their root directory (`.cursor/`, ...) does not
already exist, unless named explicitly with `-a`.

**claude-code plus universal** (`trees/claude-code+universal-symlink.txt`):

```
$ skills add <copy> --full-depth --skill '*' -a claude-code -a universal -y
  ./.agents/skills/<name>
    universal: Universal
    symlink -> Claude Code
l ./.claude/skills/project-website ../../.agents/skills/project-website      (x6)
d ./.agents/skills/<name>                                                      (real copies)
```

Canonical store: `.agents/skills/<name>/` real directory; `.claude/skills/<name>` is a **relative
symlink to the directory** (`../../.agents/skills/<name>`). No lock field marks this mode
(`installMode` is absent).

**`--copy` with both targets** (`trees/copy-two-agents.txt`, `transcripts/33-add-json.txt`): two
independent real copies, `.agents/skills/std/` and `.claude/skills/std/`, lock entry carries
`"installMode": "copy"`. The `--json` result is an array of
`{name, status, source, ref, hash, path, scope, agents[], mode, security}`; `hash` equals the lock's
`computedHash`, `security` is `null` for local sources, and `path` is the **last** agent's path, so
parse `agents` and `mode`, not `path`.

On a failed symlink (for example on Windows without developer mode) the CLI silently falls back to
a copy and says so (`symlinkFailed`; `Source`). A consumer cannot assume an agent-directory entry is
a symlink even when two targets were requested.

### 3.6 remove (`transcripts/16-*`..`18-*`)

- `remove std -y` on the claude-code+universal project removed both `.agents/skills/std` and the
  `.claude/skills/std` symlink and dropped the lock entry.
- `remove python-project -a claude-code -y` removed the claude link **and the canonical copy and the
  lock entry**. Reason (`Source`, `removeInstalledSkills`, `remove.mjs:7854-7873`): the canonical
  copy is kept only if some *other detected* agent still has the skill, and an agent counts as
  detected only if its configuration directory exists. In the sandbox none did. On a machine where
  `~/.codex` exists the result may differ. Do not rely on `-a` to keep the shared copy.
- `remove --all` removed the remaining four, left empty `.agents/skills/` and `.claude/skills/`
  directories, and left `{"version": 2, "skills": {}}` in `skills-lock.json`.
- A name is matched through `sanitizeName` against folder names and lock keys, then against the
  lock's `source`, which is how "remove everything from a source" works.
- `remove --all` only touches lock-tracked skills (untracked ones are reported and skipped). A skill
  directory outside a dot-folder (for example `skills/` or `agent/skills/`) that is untracked, overlaps
  its recorded source, or no longer matches the locked hash is kept with
  `SKILLS_REMOVE_UNMANAGED_DIR_KEPT` (`isUnmanagedProjectDir`, `Source`).

### 3.7 Global scope (`transcripts/19-*`..`25-*`, `trees/sandbox-home-global.txt`)

```
$ skills add <copy> --full-depth --skill '*' -a universal -g -y
  ~/.agents/skills/<name>   universal: Universal     (x6)
```

- Universal global install wrote **`$HOME/.agents/skills/<name>/`**, real copies. Nothing was
  created under `$XDG_CONFIG_HOME` (`~/.config/agents` does not exist), although `docs/agents.md`
  lists `~/.config/agents/skills/` as the global path for `universal`, `amp` and `replit`.
  Cause (`Source`): `getAgentBaseDir` returns the canonical directory (`homedir()/.agents/skills`)
  for any agent whose `skillsDir` is `.agents/skills` and that `readsCanonicalGlobally`, and
  `installSkillForAgent` returns right after writing it; the `globalSkillsDir` field is used only
  when scanning and removing. So for every agent in that family a global install lands in
  `~/.agents/skills`, whatever the docs table says. Only `antigravity` and `antigravity-cli`
  opt out (`globalReadsCanonical: false`, `~/.gemini/config/skills`).
- `-a claude-code -g` wrote real copies to `$CLAUDE_CONFIG_DIR/skills/<name>` (default
  `~/.claude/skills/`); copy mode writes only the agent's own directory, although the summary box
  printed `~/.agents/skills/<name>` as the canonical name. `-a claude-code -a universal -g` wrote
  `~/.agents/skills/<name>/` plus the relative symlink
  `~/.claude/skills/<name> -> ../../.agents/skills/<name>`.
- **Global lock**, a different file with a different schema (version 3, `skillFolderHash`,
  `installedAt`, `updatedAt`, `dismissed`, optionally `lastSelectedAgents`): `$XDG_STATE_HOME/skills/.skill-lock.json`
  when `XDG_STATE_HOME` is set, else `~/.agents/.skill-lock.json` (both observed;
  `locks/global-default-location.skill-lock.json`). For a local source `source` and `sourceUrl`
  are absolute paths. Its `skillFolderHash` for local sources equals the project lock's
  `computedHash` (same algorithm, section 4).
- Global `list -g` shows the same `tracked`/`untracked` vocabulary; hash drift is **not** checked
  in global scope (`if (!scope) ... getLockedSkillState`, `cli.mjs:1386`).
- `remove std -g -y` removed `~/.agents/skills/std`, `~/.claude/skills/std` and the global lock
  entry.

### 3.8 Other commands (`transcripts/34-*`, `35-*`, `32-*`)

- `init demo-skill` wrote `demo-skill/SKILL.md` with a `name`/`description` frontmatter and a short
  body skeleton (`When to use`, `Instructions`). Nothing else.
- `use <copy> --full-depth -s std` printed an 8.7 KB prompt: a fixed preamble, the `SKILL.md` in a
  `<SKILL.md>` element, and, when the skill has other files, "Supporting files for this skill were
  downloaded to: `$TMPDIR/skills-use-XXXXXX/std`". The temp directory was left behind.
- A skill folder containing a file whose name is not valid UTF-8 failed to install
  (`ENOENT ... stat '.../bad�.txt'`), wrote no lock entry and exited 0
  (`transcripts/32-add-edge2.txt`). Node decodes names lossily, so the CLI cannot even stat such a
  file. A Rust implementation must decide for itself what a non-UTF-8 name means; it cannot
  reproduce this input's hash because the reference cannot compute one.
- With symlinks in the source, the copy step emits `[SKILLS_BROKEN_SYMLINK]`,
  `[SKILLS_SYMLINK_OUTSIDE_SKILL]` and `[SKILLS_SYMLINK_CYCLE]` warnings and skips those entries;
  in-tree file and directory symlinks are dereferenced into real files
  (`transcripts/31-add-edge.txt`).

### 3.9 Network behaviour (`network/`, `transcripts/37-*`)

A guard module (`scripts/netguard.mjs`) was preloaded into every Node process with npm offline; it
replaces `fetch`, `net.Socket#connect` and `dns.lookup` with logging stubs that fail. A local
lifecycle of nine commands was run twice:

| Command (local source) | blocked attempts, telemetry ON | telemetry OFF (`DISABLE_TELEMETRY=1 DO_NOT_TRACK=1`) |
|---|---|---|
| `add ... -a claude-code -a universal -y` | 0 | 0 |
| `add ... -g -a universal -y` | 0 | 0 |
| `list` | 0 | 0 |
| `check` | 1 | 0 |
| `update -p -y` | 1 | 0 |
| `check -g` | 1 | 0 |
| `remove std -y` | 1 | 0 |
| `remove python-project -g -y` | 1 | 0 |
| `remove --all` | 1 | 0 |

Every blocked attempt was one `GET https://www.skills.sh/tele/t?...` (query elided in the log; it
carries the event name, version, agent list and skill names per `track()` in `remove.mjs:3518`). For
a local `add` no telemetry event is sent because `getOwnerRepo` is `null` for local sources.
Nothing ever contacted the GitHub API, a git host, or the audit endpoint for a local source.

## 4. Lock hash: independent verification

### 4.1 The algorithm under test

Implemented from the README section "Lock File Content Hash" only, in
`scripts/skillhash.py` (about 90 lines of Python, standard library, no port of the JavaScript):

1. Walk the skill folder. Skip any entry named `metadata.json` (file **or** directory, at any
   depth) and any **directory** named `.git`, `__pycache__`, `__pypackages__`.
2. A symlink counts as what it points to, listed under the link's own name. Skip it if broken,
   if it loops back onto an ancestor, or if its real target is outside the real skill root (a link
   to the root itself is allowed and then ends at the loop check).
3. Path = relative, `/`-separated, UTF-8 bytes.
4. Text file (no NUL byte anywhere in the file): replace every `CRLF` with `LF`. A lone `CR` is
   untouched. Binary file (any NUL anywhere): untouched.
5. Sort by path bytes (not locale).
6. SHA-256 over, for each file: `path`, `\0`, decimal length of the normalised content, `\0`,
   normalised content. Lowercase hex digest.

`Source` agrees with the README on every point (`hashSkillFiles`, `collectFiles`,
`isExcluded`, `remove.mjs:2288-2354`): `latin1` byte-level replacement for CRLF, `Buffer.compare`
sort, `String(content.length)` as byte length, link target checked against `realpath(skillDir)`.

### 4.2 Test vectors (`digests/readme-vectors.txt`)

| Files | README `computedHash` | Mine | Result |
|---|---|---|---|
| none | `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855` | same | match |
| `SKILL.md` = `# hi\n` | `93c36952d8843b33e68ae970ebabcc03e1687c9bb0dd1ecaf357060318952f55` | same | match |
| `SKILL.md` = `a\n`, `docs/b.md` = `b\n` | `b22c4d22aa319d2924312fa18fcbfedc88fa89c74dbd8f298c683e1caf7b7f24` | same | match |

The third also equals `printf 'SKILL.md\0002\000a\ndocs/b.md\0002\000b\n' | sha256sum` (checked).

### 4.3 The six real skills (`digests/verify-*.txt`)

Each row is "my hash equals the lock value". The same hash was found in every location that holds
a faithful copy, which also shows the hash is independent of the install target.

| Skill | Files hashed | Bytes | Source dir | `.agents/skills` install | `.claude/skills` install | global `~/.agents/skills` | `computedHash` |
|---|---|---|---|---|---|---|---|
| project-website | 111 | 381,841 | match | match | match | match | `60a532f1...afd2f` |
| python-project | 44 | 290,543 | match | match | match | match | `cc40317d...a1863` |
| std | 25 | 96,308 | match | match | match | match | `b92c406c...ff0ff` |
| typescript-application | 222 | 1,034,857 | match | match | match | match | `b5a253c0...69c6e` |
| vulnerabilities-scan | 949 | 24,734,698 | match | match | match | match | `e8c2ac64...decf26c` |
| webapp-project | 232 | 1,198,206 | match | match | match | match | `c077074b...ff7124` |

Full hashes are in section 3.2. The global column compares against `skillFolderHash` in the global
lock, same value.

`vulnerabilities-scan` is a real-data edge case on its own: 1015 files on disk, 949 hashed (66
files under four `__pycache__` directories excluded), 7 hashed files containing NUL bytes (left
as is), 3 text files with CRLF (normalised), 24.7 MB. It matched. Hashing it took 0.8 s of CPU in
Python, but wall time varied from seconds to over a minute on this host depending on disk cache,
so **hash on demand, never on a hot path** (see section 6).

### 4.4 The owner's pre-existing lock (`digests/verify-owner-original-lock.txt`)

`$AI_SKILLS/skills-lock.json` (written by an earlier `skills add .`) lists five skills. Result:

- `project-website`, `typescript-application`, `vulnerabilities-scan`, `webapp-project`: my hash
  of the source folder **and** of the older installed copy under `.agents/skills/` both equal the
  lock.
- `python-project`: the lock value (`ccb20fa3...`) equals my hash of the older installed copy in
  `.agents/skills/python-project`, and **differs** from my hash of the current source folder
  (`cc40317d...`). The source was edited after that lock was written (its directory mtime is later
  than the install). So the lock was right and the source moved on. This is exactly the drift the
  hash exists to show, and it is the same value the fresh install in section 3.2 recorded.
- `std` is not in that lock: it was installed without `--full-depth`, which is the discovery gap in
  section 3.1.

### 4.5 Edge-case fixture (`digests/edge-fixture-*.txt`)

A synthetic skill (`scripts/make_fixture.py`, 30 hashed files) was installed with the real CLI and
hashed by my script. Both gave
`d6a0b94b569042c32d782d42198db32c7a921f8449e75f82b0b6254367b61301`; the installed copy (symlinks
dereferenced, excluded entries absent) gave the same value again (`digests/verify-edge-install.txt`).

| Case in the fixture | What the reference does | Verified by |
|---|---|---|
| CRLF text (`crlf.txt`, 17 bytes) | CRLF -> LF, hashed as 14 bytes | file list, variant "no CRLF normalisation" differs |
| Lone CR (`lone-cr.txt`) | untouched (14 bytes) | variant "lone CR to LF" differs |
| Mixed endings (`mixed.txt`, 12 -> 9 bytes) | only CRLF pairs rewritten | file list |
| Binary with NUL and CRLF (`binary-nul.bin`) | untouched (8 bytes) | variant "normalise binary too" differs |
| Binary **without** NUL but with CRLF (`binary-nonul.bin`, 12 -> 10 bytes) | treated as text, rewritten **for hashing only**; the installed bytes keep CRLF | file list. The hash is over a normalised view, not over the stored bytes. |
| Invalid UTF-8 content, no NUL (`latin1.txt`) | bytewise CRLF replacement (13 -> 11) | file list |
| Empty file | included with length 0 | file list |
| `metadata.json` at root and in `sub/` | excluded | variant "keep metadata.json" differs |
| Directory `metadata.json.d/` | **included** (only the exact name `metadata.json` is excluded) | file list |
| `__pycache__/`, `pkg/__pycache__/`, `__pypackages__/`, `nested/.git/` | excluded | file list |
| A **file** named `.git` (`vcs-file/.git`) | **included**; the exclusion is for directories | file list |
| `node_modules/` | **included** (v1 hash excluded it, v2 does not) | variant "exclude node_modules" differs |
| Dotfile `.hidden` | included | file list |
| Symlink to file inside (`link-file.md`) | included as a file under the link name | file list, variant "do not follow" differs |
| Symlink to directory inside (`link-dir -> realdir`) | included: files appear under both `link-dir/` and `realdir/` | file list |
| Symlink to an excluded directory under a different name (`link-to-pycache`) | **included** (exclusion looks at the link's name, not the target's) | file list |
| Symlink outside the skill, broken symlink, symlink loop to the root | skipped; the CLI warns while copying | file list; variant "follow outside" differs |
| Ordering (`a/b.txt`, `a-b.txt`, `a.b.txt`, `a_b.txt`, `B.txt`, `Z.txt`, `a.txt`, `z.txt`, `a b.txt`, `e-acute`, a CJK name, `10.txt`, `9.txt`) | bytewise on the whole path, so `a-b` < `a.b` < `a/b` | variants "case-folded sort" and "length-first sort" differ |
| Executable bit | not part of the hash, preserved by the copy | `exec.sh` |

Negative controls (`digests/edge-fixture-variants.txt`): eleven algorithm variants (the reference
plus ten wrong ones) were computed over the same fixture; only the reference reproduces the CLI's value, every wrong variant
(`no CRLF normalisation`, `normalise binary too`, `lone CR to LF`, `case-folded sort`,
`length-first sort`, `omit the length field`, `exclude node_modules`, `do not follow symlinks`,
`follow outside links`, `keep metadata.json`) gives a different digest. The fixture therefore does
exercise each rule.

### 4.6 What the verification does not cover

- **Non-UTF-8 file names.** The reference cannot hash them (the install fails, section 3.8), so a
  Rust implementation has no oracle. Skip such skills with a diagnostic; do not invent a rule.
- **Unicode normalisation of names** (NFC vs NFD) is not applied by the reference; paths are hashed
  as the filesystem returns them. A skill moved from macOS to Linux may hash differently.
- **Hard links, device files, FIFOs, sockets**: skipped by the reference (`!entry.isFile()`); not
  tested.
- **Case-insensitive filesystems and Windows** (`\` separators are normalised to `/` in
  `hashSkillFiles`): not tested on this Linux host.
- **Concurrent modification** while hashing: the reference reads files in parallel with no
  snapshot; not tested.
- **`version: 1` locks**: migration is by recomputing a legacy hash (`path + content`, no length,
  `localeCompare` order, `node_modules` excluded). Not reproduced; treat v1 as "unverifiable" and
  tell the user to re-run the CLI.
- The CLI recomputes the hash of every locked skill on each project `list` and on
  `experimental_install`. For a 25 MB skill that is the dominant cost.

## 5. Skill format as used by the six skills

Structure only; no skill content is reproduced. Source: `survey/skills-structure.txt`
(`scripts/survey_skills.py`) and `survey/skill-body-mentions.txt`. All six `SKILL.md` files are
UTF-8, LF line endings, no BOM, YAML frontmatter delimited by `---` on its own lines at the top of
the file, then a Markdown body.

### 5.1 Frontmatter fields

| Field | Present in | Value shape | Notes |
|---|---|---|---|
| `name` | 6 of 6 | single-line string, 3 to 22 chars, all `^[a-z0-9-]+$` | Equals the folder name in all six (`std` is the folder `github-workflows/std`). The CLI requires it to be a string. |
| `description` | 6 of 6 | single-line string, 244 to 1005 chars (1011 bytes max) | None exceeds 1024 characters. Long single-line prose: it is what a model sees when choosing a skill. |
| `compatibility` | 3 of 6 (`project-website`, `python-project`, `vulnerabilities-scan`) | single-line string, 288 to 373 chars | Free text on required tools or runtimes, not a structured list. |
| `license` | 3 of 6 (same three) | string, 3 chars | A short SPDX-style identifier. |
| `argument-hint` | 1 of 6 (`python-project`) | string, 117 chars | A slash-command style usage hint. |

Not used by any of the six: `allowed-tools`, `metadata` (and so `metadata.internal`), `version`,
`model`, `disable-model-invocation`, `user-invocable`, lists or nested maps of any kind. Every field
is a flat scalar on one line, so a YAML subset parser would be enough for these skills, though the
CLI itself uses a full YAML parser and accepts maps (`metadata`) and other types. The frontmatter
block is 267 to 1569 bytes.

How the CLI reads it (`Source`, `parseFrontmatter` and `parseSkillMd`, `remove.mjs:2166`,
`2637`): the regexp `^﻿?---\r?\n([\s\S]*?)\r?\n---\r?\n?([\s\S]*)$`; no match means empty
data, so the skill is skipped as "missing name". `name` and `description` must be non-empty strings
after `sanitizeMetadata` (terminal escape sequences stripped, newline runs replaced by a space,
trimmed). `metadata.internal: true|"true"|"1"` hides a skill unless `INSTALL_INTERNAL_SKILLS` is
set or the skill is named explicitly. Unknown fields are ignored, not rejected.

### 5.2 Body and bundle shape

| Skill | `SKILL.md` bytes | Body lines | h1/h2/h3 | Files in bundle | Bundle bytes | Top-level directories | Other top-level files |
|---|---|---|---|---|---|---|---|
| project-website | 14,298 | 216 | 2/5/8 | 111 | 381,841 | `references/` (5), `scripts/` (2), `template/` (91), `template-chat/`, `tests/` (3) | `AGENTS.md`, `CLAUDE.md`, `README.md`, `LICENSE`, `.gitignore` |
| python-project | 32,250 | 463 | 1/8/11 | 44 | 290,543 | `references/` (5), `scripts/` (2), `skills/`, `template/` (25), `tests/` (2) | `llms.txt`, `llms-full.txt`, `AGENTS.md`, `CLAUDE.md`, `README.md`, `CHANGELOG.md`, `LICENSE`, `.gitignore` |
| typescript-application | 10,812 | 170 | 1/8/7 | 222 | 1,034,857 | `references/` (16), `templates/` (201), `tests/` (1) | `AGENTS.md`, `CLAUDE.md`, `README.md` |
| vulnerabilities-scan | 16,871 | 224 | 1/5/9 | 949 | 24,734,698 | `references/` (8), `scripts/` (44), `templates/` (4), `tests/` (137), `docs/`, `schemas/`, `prds/`, plus dot-directories `.agenthicc`, `.pytest_cache`, `.research`, `.ruff_cache`, `.scratch` | `README.md`, `.gitignore` |
| webapp-project | 21,032 | 327 | 1/6/9 | 232 | 1,198,206 | `references/` (19), `template/` (208), `tests/` (1), `docs/` | `README.md` |
| std | 8,358 | 143 | 1/7/0 | 25 | 96,308 | `references/` (12), `scripts/` (2), `templates/` (8), `tests/` (2) | none |

Observations:

- **Progressive disclosure is the design.** Bodies are 8 to 32 KB (143 to 463 lines) and point at
  their own `references/*.md`: every file in `references/` is named in the body of all six skills
  (distinct references named equals files present: 5/5, 5/5, 16/16, 8/8, 19/19, 12/12). The body is
  therefore a router; the detail is loaded on demand with ordinary file reads. A host that loads
  only `SKILL.md` and lets the agent open `references/` files by relative path is sufficient.
- **References are relative paths with no link syntax.** The body mentions `references/<file>.md`
  and `scripts/<file>` in prose or code spans, not as Markdown links, so relative-link resolution
  against the skill directory is a convention the host must supply, not something a Markdown
  parser gives for free.
- **`scripts/` are Python.** Present in four skills (2, 2, 44, 2 files). 52 files in `project-website` and 2 in `vulnerabilities-scan`, 3 in
  `webapp-project` carry the executable bit. Nothing in this study executed them.
- **`llms.txt` / `llms-full.txt`** exist only in `python-project` (2,289 and 10,070 bytes); its body
  mentions them 8 times. The other five have none. They are ordinary files to the CLI and to the hash.
- **Bundles are not small.** Four skills carry a full project `template/` or `templates/` tree (91
  to 208 files, up to 1 MB), and `vulnerabilities-scan` carries tests, fixtures, research notes and
  tool caches (24.7 MB, 733 JSON files, 7 binary files, 3 CRLF text files). `AGENTS.md` and
  `CLAUDE.md` inside a skill folder are skill-maintenance instructions, not project instructions;
  a loader that scans for `AGENTS.md` / `CLAUDE.md` must not descend into skill folders.
- **Skills contain nested `SKILL.md` files.** `python-project/template/skills/{{project_name}}/SKILL.md`
  is a template for generated projects. A recursive "find every `SKILL.md`" would register it with
  an unsubstituted `{{project_name}}` as its name; the CLI's full-depth scan rejects it only
  because the YAML parses as a map and fails the string check.
- **Nesting depth varies.** Five skills sit directly under the source root; `std` sits at
  `github-workflows/std` (one grouping directory). Installed, they are all flat
  `<skills-dir>/<name>/`.
- **Skills assume a host.** The three `compatibility` strings describe tool requirements; the
  `description` strings are written as trigger conditions ("Use when ..."). Neither field is
  machine-structured.

## 6. Implications for `craft-skills`

These follow from the observations above. They are proposals for the crate design, not decisions;
items that need a product decision are in 6.7.

### 6.1 Using the CLI with craft today

Craft needs no integration to consume what the CLI installs. From a project root:

```
npx skills add ~/ai-skills --full-depth --skill '*' -a universal -y     # project, real copies in .agents/skills/
npx skills add ~/ai-skills --full-depth --skill '*' -a universal -g -y  # user level, lands in ~/.agents/skills/
```

`--full-depth` is required to get `std`. Use `-a universal` so the result is a real directory per
skill and nothing is written under another tool's dot-directory. `skills-lock.json` is then a
committed record of what was installed and its hash. A Claude-Code-only install
(`-a claude-code`) puts the skills in `.claude/skills/`, which craft can also read (6.2).

The craft repository has an untracked `.agents/` directory of its own; this study did not touch it.
Installing there is the owner's decision (6.7).

### 6.2 Discovery paths and precedence

What a skill-aware agent platform has to read in order to see what `npx skills` installs
(`Observed` for rows marked O, `Source` for S):

| Scope | Directory | Written by CLI when | Evidence |
|---|---|---|---|
| Project | `<project>/.agents/skills/<name>/` | any universal target, `-a universal`, `-a codex`/`cursor`/`gemini-cli`/... (shared dir); canonical store for symlink mode | O |
| Project | `<project>/.claude/skills/<name>/` | `-a claude-code` (copy or symlink to the canonical dir) | O |
| Project | `<project>/<agent skillsDir>/<name>/` for the other agents (for example `.goose/skills`, `.continue/skills`, per `docs/agents.md`) | their own `-a` | S |
| Global | `~/.agents/skills/<name>/` | any `.agents/skills` agent with `-g`, and `-a universal -g` | O |
| Global | `~/.config/agents/skills/` (`$XDG_CONFIG_HOME/agents/skills`) | **not written by 1.9.1**; the package docs list it for `amp`, `replit`, `universal`; other tools may use it | S (and doc mismatch) |
| Global | `$CLAUDE_CONFIG_DIR/skills/` (default `~/.claude/skills/`) | `-a claude-code -g` | O |

Recommendations:

1. **Read `.agents/skills/` first-class** in project and global scope. It is the interoperable store
   and the only one the owner's skills need. Treat `.claude/skills/` as a compatible second source
   rather than a Claude-only one, since it holds the same bytes (copy) or is a link to the same
   directory.
2. **Also read `~/.config/agents/skills/`** (honouring `XDG_CONFIG_HOME`), read-only. The CLI's own
   docs say that is where the `universal` family lives, observed behaviour says `~/.agents/skills`.
   Reading both costs one `stat` and protects against the docs being right for another CLI
   version or tool.
3. **Precedence** (a proposal, the CLI defines none because it never resolves names at runtime):
   project over global; within a scope `.agents/skills` over `.claude/skills` over any
   craft-specific directory; the first definition of a name wins and later ones are reported as
   shadowed diagnostics in `skill.list`, never silently dropped. The CLI's discovery does the same
   first-wins by `name` and also dedupes by the real path of `SKILL.md`.
4. **Dedupe by canonical path first.** In symlink mode the same skill appears at
   `.agents/skills/x` and `.claude/skills/x` (a symlink to it). Resolve with `realpath` and count it
   once, or the second visit looks like a name collision.
5. **Key a skill by its frontmatter `name`, and also keep the folder name.** The installed folder is
   `sanitizeName(name)`; `list` shows the frontmatter name; the lock is keyed by the name that was
   installed (which `--rename` can change). A symlinked folder `linked` containing `name:
   linked-skill` is a valid case (section 3.3). Report both, and decide collision on the
   frontmatter name.
6. **Discovery depth.** Skills in an install directory are exactly one level down
   (`<dir>/<name>/SKILL.md`). Do not scan recursively below that: skill bundles contain
   `template/` trees and nested `SKILL.md` files (section 5.2) that are not skills of their own.
   The CLI itself needs `--full-depth` only for source repositories, never for install directories.
7. **Hidden entries.** The CLI scanner (`scanInstalledSkillNames`) ignores directory names that begin
   with `.`; do the same so `.system` or `.curated` folders are not mistaken for skills.

### 6.3 Parsing

- Accept the frontmatter regexp the CLI uses (optional BOM, `\r?\n`). Require `name` and
  `description` as non-empty strings; skip the skill with a structured diagnostic (path, reason)
  otherwise, as the CLI does; never fail the whole listing for one bad skill.
- Strip terminal escape sequences and collapse newlines in `name` and `description` before they are
  stored, shown or put in a prompt. The CLI does this (`sanitizeMetadata`) because the values are
  untrusted input that ends up in a terminal and, for craft, in a model's context.
- Ignore unknown fields; keep a pass-through map (`compatibility`, `license`, `argument-hint`,
  `metadata`) rather than a closed struct, so the next field does not need a protocol change.
  `metadata.internal` should hide a skill from listings by default.
- Size limits are a craft decision: observed bodies are up to 32 KB, descriptions up to 1005
  characters (a 1024 limit would not have rejected any), bundles up to 25 MB.

### 6.4 Symlink handling

- The CLI's own invariant is "a symlink inside a skill is followed only if its target is inside the
  skill's real root; broken, looping and escaping links are skipped with a warning". Use the same
  rule for every file read on behalf of a skill (`references/...`, `scripts/...`), and compare
  **real** paths, not lexical ones.
- A skill directory may itself be a symlink: to its canonical copy (symlink mode), or to a checkout
  elsewhere (the user's own `linked` case). Following it is expected; the "inside the skill root"
  check must then use the symlink's resolved root.
- Do not assume an entry in a second directory is a symlink: failed symlinks fall back to copies
  and `--copy` always copies.
- Relative symlink targets are relative to the link's directory (`../../.agents/skills/<name>`);
  a project moved or copied as a whole keeps working, one copied without its `.agents/` does not.
- Never write through a skill symlink.

### 6.5 Lock verification and trust

What the lock gives and does not give:

- **Gives**: for each skill the CLI installed, a SHA-256 over its file set, so craft can tell
  `tracked` (matches), `modified` (differs), `missing` (in lock, not on disk) and `untracked` (on
  disk, not in lock), plus a provenance string (`source`, `sourceType`; for git sources also
  `ref`, `commit`). The algorithm is fully specified (section 4) and I reproduced it from the
  README alone.
- **Does not give**: authenticity. The lock sits in the project beside the skills (and in `~` for
  global) and is writable by whoever can write the skills. A matching hash means "unchanged since
  the CLI wrote this lock", not "reviewed" or "from a trusted publisher". The CLI's own message says
  "Review skills before use; they run with full agent permissions".

Proposed behaviour for `craft-skills`:

1. Parse `skills-lock.json` v2 (`version`, `skills{name -> {source, sourceType, computedHash, ...}}`).
   Unknown fields are preserved by the CLI (`skillName`, `installMode`, `subagents`, `via`, `commit`,
   `sourceUrl`, `ref`, `skillPath`), so ignore, do not reject. Reject `version` other than 1 or 2
   with a diagnostic. Treat v1 as unverifiable (its hash is a different algorithm).
2. Expose a **verification state per skill** on `skill.list`: `tracked`, `modified`, `untracked`,
   `missing`, `unverifiable` (empty hash, v1, non-UTF-8 path, read error), with the lock's
   `sourceType` and `source`. This mirrors the CLI's vocabulary so users see the same words in both
   tools.
3. **Compute the hash lazily and off the request path.** One skill is 25 MB and 949 files; the CLI
   recomputes everything on each `list`. Compute on first `skill.list` of a session or on an
   explicit verify call, in a blocking-pool task with cancellation, cache by
   `(path, newest mtime, total size)`, and never hash on a prompt-building path.
4. **Treat state as a trust input, not a gate.** `modified` and `untracked` skills are
   user-authored or hand-edited content. Existing craft policy already says skill text is
   "user-authored, untrusted" and cannot grant permissions (`docs/extensions/skills-hook.md`); keep
   that, and surface the state in the client so the user can decide what to enable. Do not refuse to
   load a modified skill by default: hand-editing a skill is a normal workflow (the owner's lock was
   stale for `python-project` simply because the author kept working).
5. **Never execute anything for verification.** Hashing reads files only. Skill `scripts/` run
   only through the normal tool and approval path (craft-tools, craft-permissions), with the skill
   directory as untrusted content like any other repository file.
6. **Do not log skill content or the model-visible `description` at info level**; log name, path,
   state and hash prefix.

### 6.6 What `craft-skills` should not do

- **Do not shell out to `npx skills`** for discovery, verification or `skill.list`. It needs Node
  >= 22.20 and network for the first run, its `check`/`update`/`remove` send telemetry unless the
  environment disables it, it auto-detects the host agent from environment variables and changes
  behaviour, its exit code is 0 on some failures, and its discovery of nested skills depends on a
  flag. If craft ever offers install/update, wrap it deliberately with the isolation used here
  (`env -i`, `DISABLE_TELEMETRY=1`, `DO_NOT_TRACK=1`), `--json`, and result parsing instead of exit
  codes.
- **Do not write `skills-lock.json`, `.agents/skills/` or `~/.agents/.skill-lock.json`** in the
  first version. Read-only support avoids a second writer racing the CLI (it uses a `.lock` mutex
  file and an atomic rename, which craft would have to honour).
- **Do not recurse for skills inside skill folders**, and do not treat `AGENTS.md` / `CLAUDE.md`
  inside a skill as project instructions (section 5.2).
- **Do not trust the lock's `source` as an authority**, and do not fetch it. For `local` entries it
  is a path (relative to the lock) that may not exist on another machine; for git entries it is a
  URL that craft must never fetch automatically.
- **Do not reproduce the CLI's `remove` semantics** (it can delete the shared canonical copy when
  `-a` names one agent, section 3.6).
- **Do not hash or load whole skill directories into memory**; stream files.
- **Do not depend on the symlink layout** (6.4) or on the documented global path (6.2).

### 6.7 Documented versus observed

| Claim in the package docs | Observed | Consequence |
|---|---|---|
| Symlink is the default and recommended install method (`docs/commands.md`) | Default is **copy** when all targets share one directory (the universal-only case); symlink only with two or more distinct skills directories; `--copy` forces copy | Do not expect links under `.agents/skills/` |
| Global path of `universal`, `amp`, `replit` is `~/.config/agents/skills/` (`docs/agents.md`) | Global install lands in `~/.agents/skills/`; `~/.config/agents` never created | Read both |
| `--agent` limits removal to those agents | `remove -a claude-code` also removed the canonical copy and the lock entry when no other agent was detected | Treat `-a` on remove as unsafe |
| README: lock hash "covers the files the CLI installs into `.agents/skills/<name>`" | The recorded value is computed from the **source** folder and equals the installed copy only because the copy is faithful (true in every case tested). `--rename` rewrites `SKILL.md` and the hash follows | Verify the installed files, which is what craft sees |
| `update` keeps skills current | Does nothing for `local` sources in either scope | Local skills are refreshed only by re-running `add` / `experimental_install` |
| Installation fails loudly | Exit 0 with "Failed to install" (non-UTF-8 name) | Parse output, not exit code |
| `add` finds all skills in a repo | Misses nested ones such as `github-workflows/std` without `--full-depth` | Use `--full-depth` or `-s <name>` |

### 6.8 Open questions

1. **Does craft read `.claude/skills/`**, or only `.agents/skills/` and craft's own directory? Section
   6.2 recommends reading both; the cost is that a Claude-Code-only user sees skills in craft too.
   Product decision.
2. **Name collisions across scopes and sources**: first-wins with a shadow diagnostic (proposed), or
   an error? And does a project skill with the same name as a global one replace it entirely or only
   its description?
3. **Activation model.** How does a skill reach the model: description list in the system prompt
   with the body loaded through a tool call, or inlined? The body sizes (8 to 32 KB) and the
   router-style `references/` layout fit the first; `SkillProvider::skill_snippets`
   (`docs/extensions/skills-hook.md`) currently returns text snippets for named `SkillId`s.
   `AgentProfile.skills` names skills explicitly; what makes a skill implicitly available?
4. **Relative references.** Who resolves `references/foo.md` for the agent: the file tools with the
   skill directory added to the read allow-list, or a dedicated `skill.read` method? This decides
   what the permission broker sees for reads outside the workspace (`~/.agents/skills` is outside
   the project).
5. **Scripts.** Skills ship Python and shell under `scripts/`. Should craft run them at all, and if
   so through which approval class? None of the six needs more than reading plus ordinary tool use,
   but all four with scripts describe running them.
6. **Which frontmatter fields does craft honour**: `argument-hint`, `compatibility` (informational?),
   `license`, `metadata.internal`? Fields outside `name`/`description` are used by 3 of 6 skills.
7. **Size and count limits** for skill discovery in a large home directory, and for the lazy
   hash cache (6.5.3).
8. **Lock state in the protocol.** Is `tracked/modified/untracked/missing/unverifiable` part of
   `skill.list`'s public schema now, or an extension? It must be a versioned enum with an unknown
   fallback.
9. **Windows and macOS.** Not tested: NFC/NFD names, case-insensitive disks, junctions
   (`createSymlink` uses a junction on Windows), `\` separators.
10. **Version drift.** Everything here is `skills@1.9.1`, whose docs and behaviour already disagree
    (6.7). Re-run `scripts/` against newer releases before depending on a detail; the global lock
    schema (`version: 3`) and the `experimental_*` commands are explicitly unstable.
11. **Git and URL sources, `find`, `experimental_sync`**, private-repo flows and the audit endpoint
    were deliberately not run. Their lock fields (`commit`, `ref`, `sourceUrl`, `skillPath`,
    `wellKnownDigest`) are known from source only.

## 7. Evidence index

Everything the conclusions rely on is in `docs/research/skills-cli/` (scrubbed: sandbox paths
replaced by `$STUDY`, `$SANDBOX_HOME`, `$AI_SKILLS`, `$CRAFT`; process ids by `PID`; no secrets or
credentials were read or recorded).

| Path | Content |
|---|---|
| `scripts/sk.sh`, `scripts/skg.sh`, `scripts/run.sh` | The isolation wrapper (`env -i`, sandbox `HOME`/`XDG_*`/`TMPDIR`/npm cache, telemetry off), the same with the network guard and npm offline, and the transcript cleaner |
| `scripts/netguard.mjs` | The `NODE_OPTIONS=--import` module that blocks and logs `fetch`, socket connects and DNS |
| `scripts/skillhash.py`, `scripts/verify_lock.py`, `scripts/variants.py`, `scripts/make_fixture.py`, `scripts/vectors.sh` | Independent hash implementation, lock comparer, negative-control variants, edge fixture builder, README vector check |
| `scripts/survey_skills.py`, `scripts/mentions.sh`, `scripts/counts.sh` | The structure-only survey behind section 5 and the install-versus-source file counts |
| `scripts/netrun2.sh`, `scripts/fingerprint.sh`, `scripts/copy.sh` | The per-command network-attempt run, the before/after fingerprint, and the read-only copy of the owner's repository |
| `transcripts/01..51-*.txt` | Cleaned command transcripts, numbered in the order of section 3 |
| `locks/*.json` | The project locks written for universal, claude-code, copy-two-agents and the edge fixture; the owner's pre-existing lock; the global lock |
| `trees/*.txt` | `find` listings (type, path, symlink target) of each resulting install |
| `digests/readme-vectors.txt` | The three README vectors against my implementation |
| `digests/verify-*.txt` | Per-install hash comparison (universal, claude-code, global, edge, owner's lock) |
| `digests/edge-fixture-files.txt` | Every file the edge fixture contributes (path, normalised length) and every skipped entry with the reason |
| `digests/edge-fixture-variants.txt` | The ten wrong-algorithm controls |
| `network/telemetry-on.txt`, `network/telemetry-off.txt` | Blocked-attempt counts per command |
| `survey/` | Frontmatter and bundle structure; body mention counts |
| `mtimes/before.txt`, `mtimes/after.txt` | Fingerprints of the paths that had to stay untouched |

To reproduce: build the sandbox with `scripts/sk.sh` (edit the `S=` root), copy the skills source
into it, and run the commands in the transcript headers. The CLI itself is fetched by
`npx --yes skills@1.9.1`.
