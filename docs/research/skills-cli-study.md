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
   ordering). Eleven deliberately wrong variants of the algorithm all fail to reproduce it.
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
