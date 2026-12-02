# Testing

Where the tests live, what each layer proves and how to run them. Which test
proves which acceptance criterion is in [`acceptance-matrix.md`](acceptance-matrix.md);
the provider test doubles are described in [`provider-testing.md`](provider-testing.md)
and the opt-in live suites in [`live-testing.md`](live-testing.md).

## Layers

| Layer | Where | What is real | What is fake |
|---|---|---|---|
| Unit and property tests | `src/**` of every crate | the module | its collaborators |
| Subsystem tests | `crates/<crate>/tests/` | one crate and its ports | the other side of each port |
| Daemon end to end | `crates/craft-daemon/tests/` | the whole daemon (SQLite, services, supervisor, worker, tools, broker, server), driven through the SDK | the LLM (scripted provider server) |
| CLI and TUI against fakes | `crates/craft-cli/tests/`, `crates/craft-tui/tests/` | the client | the server (a protocol-level fake) |
| **Real processes** | `crates/craft-e2e/tests/` | the `craft` and `craft-daemon` executables, started and stopped like a user does, the TUI in a real pseudo-terminal | the LLM only |

## Real-process tests (`craft-e2e`)

`craft-e2e` is a test-only crate. It builds the real executables and runs
them as separate processes:

* `craft daemon start` launches `craft-daemon` in the background, with
  `CRAFT_CONFIG_DIR`, `CRAFT_DATA_DIR`, `CRAFT_STATE_DIR` and
  `CRAFT_RUNTIME_DIR` inside a fresh temporary directory per test, and no
  TCP listener (`-- --no-tcp`), so tests run in parallel without sharing
  anything. Every other `CRAFT_*` variable of the developer's environment is
  removed.
* The daemon's only provider is a scripted LLM (`MockedProviderServer`, the
  OpenAI wire format) declared in the user configuration file like any other
  `[[providers]]` entry; the API key is read from a private file.
* `craft` commands are run with `--json` and their documents and exit codes
  asserted.
* The TUI (`craft` without arguments) runs in a pseudo-terminal
  (`portable-pty`) whose output feeds a `vt100` emulator; the test types
  keys, reads the reconstructed screen, sends signals and reads the pty's
  terminal modes. Like a real terminal, the harness answers the device
  attribute and cursor position queries.
* Dropping a test's home stops its daemon (SIGTERM, then SIGKILL), also when
  the test fails.

| File | Proves |
|---|---|
| `cli_real_daemon.rs` | `craft daemon start/status/stop`, `version`, `doctor`, `session create/send --wait/attach/inspect`, `process list`, `permission list/approve` against the real daemon; a running session inspected without attaching (AC-024); an approval decided by another process (AC-010); `attach --follow` ends with exit 130 on SIGINT |
| `tui_pty.rs` | the TUI's real run path at 80x24 and 60x20 (first frame, typing, streamed text, approval with the keyboard, quit); terminal restoration on exit and SIGTERM; a TUI killed with SIGKILL mid-turn while the turn continues and a new TUI reattaches (AC-017, PRD 01 Phase 4 exit); the same with `craft session attach --follow`; two TUIs on one session |
| `live_tui.rs` | live smoke, `#[ignore]` and env-gated (below) |

### Running them

```bash
cargo test -p craft-e2e                       # everything except the live smoke tests
cargo test -p craft-e2e --test tui_pty        # only the terminal tests
cargo test -p craft-e2e --test tui_pty -- two_tuis --nocapture
```

The first test that needs the executables runs
`cargo build --bins -p craft-cli -p craft-daemon` with the profile and target
directory of the test binary (a no-op when they are current). The tests are
gated only on that build: if it fails, they fail. To use executables built
elsewhere, set `CRAFT_E2E_BIN_DIR` to a directory containing `craft` and
`craft-daemon`.

Requirements: a Unix system with pseudo-terminals and `git` (the workspace
directory of the scenarios is a git repository). The files are
`#![cfg(unix)]`; on other platforms they compile to nothing.

A failing terminal test prints the emulated screen at the moment it gave up,
framed, together with what it was waiting for. Timeouts are generous (60 s per
step, 120 s for the daemon to become healthy) because the suite often runs on
loaded machines; a test that is merely slow still passes. Each test starts its
own daemon, so the suite takes minutes, not seconds.

### Writing a terminal test

* Wait for what a user would see (`Terminal::wait_for_text`,
  `Terminal::wait_for`), never sleep for a fixed time.
* Type text with `Terminal::type_text` (one character at a time, like a
  person: a burst of bytes would be taken for a paste) and keys with
  `Terminal::send` and the constants in `craft_e2e::pty::keys`.
* Prepare state with `craft` commands (`CraftHome::scenario`) and check
  daemon state with them (`CraftHome::wait_inspect`), not with internal
  APIs: the point of these tests is that nothing but the public surfaces is
  used.
* End with `Terminal::assert_restored` after a normal exit: cooked mode with
  echo, main screen, visible cursor, no mouse reporting, no bracketed paste.

### Live smoke tests

`live_tui.rs` drives one tiny, harmless turn through the TUI against a real
model endpoint, once per provider adapter:

```bash
CRAFT_LIVE_ANTHROPIC_BASE_URL=http://127.0.0.1:18765 \
CRAFT_LIVE_OPENAI_BASE_URL=http://127.0.0.1:4000/v1 \
  cargo test -p craft-e2e --test live_tui -- --ignored --nocapture
```

`CRAFT_LIVE_MODEL` (default `gpt-6-luna`) and `CRAFT_LIVE_API_KEY` (default
`unused`) apply to both. Endpoints must be on the loopback interface unless
`CRAFT_LIVE_ALLOW_NON_LOOPBACK=1`. The tool policy is `deny`, so nothing the
model asks for runs. Provider traffic is not recorded: the daemon builds its
own HTTP transport from configuration and has no switch for the recording
transport.
