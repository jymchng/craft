# Configuration state, round 2 (second researcher)

Recorded for the hands-on study of Claude Code 2.1.333 (`docs/tui/claude-code-hands-on-journal.md` §4).
Hashes are SHA-256 of the files named; only hashes and key names are recorded, never contents.

| File | Before | After |
|---|---|---|
| `~/.claude/settings.json` | `3634f3e22bbe8a00c83bedebb5ad16ca7355aa1b8bbcd4a046212c45c57e1f41` | same |
| `~/.claude/plugins/known_marketplaces.json` | `ab2003ac7545c417cb4332af9bbc024d38d814465956a84c5ded7f674ac6e978` | same |
| `~/.claude/plugins/installed_plugins.json` | `402bc0b7c95be5491c2883d0fff8c8dd19df8896cea34a422fc2b2f9e1a49337` | same |
| `~/.claude.json` | `e93dce5ce6c0171218da65cd92e5a7633cbd23cf1f388dfb06f7afc8e2bfb573` | `59a86b5bb79a43ae70c734821c8b9a9b64a386610239743d13d953bfd4a94c30` (written continuously by Claude Code and other sessions) |
| `~/.claude/keybindings.json` | absent | absent |

Intermediate values seen while a change was active (all restored):

| State | `settings.json` | plugin registries |
|---|---|---|
| `editorMode` set to `vim` | `da3d06e9…8ffbd` | unchanged |
| `editorMode` back to `normal` (key present) | `3830a552…fecdb` | unchanged |
| `tui` = `default` after `/tui classic` | `953faa56…fdfe57f` | unchanged |
| Marketplace added (project scope) | unchanged | `known_marketplaces.json` `2356eb03…aa9c0e` |
| Plugin installed (project scope) | unchanged | `installed_plugins.json` `4ee41c78…fdeb` |

Restoration method for the two settings keys: the key was removed and the file rewritten as
`json.dumps(obj, indent=2, ensure_ascii=False) + "\n"`, which reproduced the original bytes (hash
equal to the "before" value).

User plugin and marketplace names were read (names only): marketplaces `anthropic-plugin-directory`,
`caveman`, `claude-plugins-official`; plugin `caveman@caveman`. None was enabled, disabled, updated or
removed.
