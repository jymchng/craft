# Memory: instruction files and saved memories

Craft gives an agent two kinds of memory, as Claude Code does:

| Kind | Who writes it | Where it lives | How you see it |
|---|---|---|---|
| **Instruction files** (`CLAUDE.md`, `AGENTS.md`, rules) | you and your team, reviewed like code | the repository and your home directory | `/memory` (Instructions tab), `craft memory instructions` |
| **Saved memories** | the agent (its memory tool) or you (`/remember`, `craft memory save`) | the daemon's database, with every revision kept | `/memory` (Memories tab), `craft memory list` |

Every session is equivalent: a session started from the TUI, `craft -p`, the
agent hub, an IDE or a sub-agent loads the same instruction files and sees the
same memories of its user, project and workspace. The daemon decides what a
session may read and write; clients only show it.

The design is in [architecture/memory.md](../architecture/memory.md); the
protocol methods in [api/requests.md](../api/requests.md) (`instructions.resolve`,
`memory.*`).

## Instruction files

Craft reads, broadest first and never overriding one another:

1. **managed** policy files set by an administrator (`/etc/craft/instructions.md`,
   `/etc/claude-code/CLAUDE.md`);
2. **user** files: `~/.claude/CLAUDE.md`, `$XDG_CONFIG_HOME/craft/instructions.md`
   and unscoped rules under `~/.claude/rules/`;
3. **project** files from the workspace root down: `AGENTS.md`, `CLAUDE.md`,
   `.claude/CLAUDE.md`, `.craft/instructions.md`, each followed by the files it
   imports with `@path` (at most four levels deep);
4. unscoped rules `.claude/rules/**/*.md` and `.craft/rules/**/*.md`;
5. **local** files that are not checked in: `CLAUDE.local.md`,
   `.craft/instructions.local.md`.

A nested `docs/CLAUDE.md` and a rule with `paths:` front matter load **on
demand**, the first time the agent touches a file below them. The transcript
then shows a dim line, exactly where it happened:

```text
• Loaded docs/CLAUDE.md
```

The activation is durable: every later request of the session carries the
file, also after `/compact` and after a daemon restart.

Instruction files are context, not configuration: no file can change a
permission or approve a tool call. Repository files are marked as untrusted
repository content unless the operator trusts the repository.

## `/memory` in the TUI

`/memory` opens an overlay with two tabs (Tab or Left/Right switches,
Esc closes). `/memory memories` opens the second tab directly. The command is
offered only when the daemon lists `instructions.resolve` or `memory.list`;
otherwise it stays in the command list, dimmed, naming the missing method.

### Instructions tab

One row per file in the order the model sees them: the scope (`managed`,
`user`, `project`, `local`), the path (imports indented with `└ @`), the
injected size and flags (`import`, `rule`, `on demand`, `untrusted`,
`truncated`). Under the list, the selected file's label (the words the model
sees in `Contents of <path> (<label>)`), its trust, its size on disk, what
activated it and its `paths:` globs. Files that were skipped or cut are listed
last with the reason (`depth_exceeded`, `import_cycle`,
`external_import_untrusted`, `too_large`, ...).

**Enter** opens the selected file in `$VISUAL` or `$EDITOR` (else `vi`) on
this machine, for your own files only (user, project and local scope). Managed
policy files are read-only. The daemon never writes instruction files; when
the daemon runs on another machine the TUI says the file is not here. After
the editor closes the list is resolved again; the next model request reads the
new text.

### Memories tab

One row per memory: `!` when it was written after untrusted tool output
(for example `http.fetch`: check it before relying on it), the name, the type
(`user`, `feedback`, `project`, `reference`), the scope (`user`, `project`,
`workspace`, `session`, `agent`), the revision, its age and the one-line
description the agent sees in its memory index.

| Key | Effect |
|---|---|
| Up/Down, PageUp/PageDown | move |
| `s` | filter by scope (all, user, project, workspace, session, agent) |
| `t` | filter by type |
| `h` | show or hide deleted memories |
| Enter | open the memory: its body, links, checked claims and history |
| `e` | edit the body in the external editor; it is saved with `memory.update` against the revision you opened (a change made elsewhere meanwhile is refused and the memory reloaded) |
| `d` | delete, after a confirmation. A delete is a tombstone: the memory leaves the agent's index, its history stays |
| Esc | close the memory, then the overlay |

In an open memory, Up/Down selects a revision of the history, **Enter** shows
that revision and **`r`** restores it (after a confirmation): restoring writes
a new revision with the old content, so nothing is ever lost. This is also how
a deleted memory comes back (`h` shows it, Enter, pick a revision before the
delete, `r`).

The list stays current while the overlay is open: it follows the daemon's
durable change feed (`memory.changes`), so memories written by the agent, by
another session or by another client appear within seconds. When the feed has
been pruned past the TUI's position, the list is loaded again and the feed
continues from the point the daemon names.

Memory text is written by a model and may quote untrusted content: the TUI
shows it as plain text, never interprets it, and never puts a body into the
transcript.

## `/remember`

Claude Code has no `#` quick-add (typing `# text` just sends a prompt).
Craft's equivalent is `/remember`:

```text
/remember Deploys go through `make release`, never by hand
/remember feedback Prefer one test per behaviour change
```

It opens a short form: the text, the **type** (Left/Right; `project` by
default, or the first word when it names a type), the **scope** (`project` by
default: every session of this project; `user`: you, in every project;
`workspace`; `session`), and the **name** (derived from the text unless you
type one). With text given, the focus starts on Save: one Enter saves.

The first line becomes the description the agent's index shows. When the
scope already has a memory of that name, the daemon refuses and names up to
three similar memories; they appear under the form and Enter on one **updates
it instead** (its history keeps the old text). Secret-shaped text (keys,
tokens, passwords) is refused by the daemon.

## Transcript lines

Memory activity appears as dim system lines, like Claude Code's notices:

```text
• Loaded docs/CLAUDE.md
• Recalled 2 memories
• Saved memory: deploy-steps (project)
• Updated memory: review-style (project) after untrusted output of http.fetch
• Deleted memory: old-ci (project)
• Restored memory: old-ci (project) to revision 1
```

They carry names and scopes only, never a body.

## `craft memory` on the command line

The CLI uses the same daemon methods; see `craft memory --help` and
[api/cli-output.md](../api/cli-output.md) for the exact output and exit codes.

```bash
craft memory list --session ses_01J...            # what the session's scopes hold
craft memory show deploy-steps --session ses_01J... --history
craft memory save --session ses_01J... --type feedback "Prefer small PRs"
craft memory edit deploy-steps --session ses_01J...  # opens $EDITOR
craft memory rm old-ci --session ses_01J...
craft memory restore old-ci --revision 1 --session ses_01J...
craft memory export ./memory-backup --session ses_01J...
craft memory import ./memory-backup --session ses_01J...
craft memory instructions --session ses_01J...
```

Every subcommand accepts `--json`. Without `--session`, `--workspace` or
`--project` only your own user-scope memories are reachable.

`export` writes the Claude Code layout (`MEMORY.md` plus one `<name>.md` per
memory with `name`, `description` and `metadata.type` front matter), so a
Claude Code memory directory can be imported and a Craft project exported for
review. Import is always an explicit command: an exported directory inside a
repository is never loaded as memory by itself.
