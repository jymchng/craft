# Claude Code daemon and socket directory captures (2.1.335)

Raw evidence saved by the coordinator after the study agent stopped on an error (2026-12-03), before the study was written. Isolated launch under `~/.cache/craft-ux-daemondir`, with its own `CLAUDE_CONFIG_DIR` and `env -i`.

| Folder or file | Scenario |
|---|---|
| `s1-startup-xdg-root-warning.txt` | Startup banner with `XDG_RUNTIME_DIR=/run/user/0` (root-owned) and no `CLAUDE_CODE_TMPDIR`: the "Cross-session messaging is off" warning |
| `s1-status-peer-address.txt`, `s2-debug.log` | Status and debug log of the first runs |
| `A-xdgroot-notmpdir/` | `XDG_RUNTIME_DIR` root-owned, no `CLAUDE_CODE_TMPDIR`: debug log, socket listing (`uds.txt`), banner, session record |
| `C-xdgroot-claudetmpdir/` | Same, with `CLAUDE_CODE_TMPDIR` pointing at a private directory |
| `D-claudetmpdir-only/` | `CLAUDE_CODE_TMPDIR` only |
| `launch.sh`, `ext.py` | The launch and extraction helpers used |

Key line (`A-xdgroot-notmpdir/debug.log`): `sockets directory /run/user/0/cc-socks refused (EACCES …); trying the per-uid fallback /tmp/cc-socks-1000`, then `refusing to bind — cross-session messaging is OFF … owned by another user (owner 0:0, mode 0700)`.

The 90 MB `binstrings.txt` (strings of the Claude Code binary) is not committed.
