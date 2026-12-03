# Lessons learned while building craft

This page records what was learnt while building craft with a coordinating agent and many parallel
subagents. It covers owner decisions, engineering and integration practice, operational incidents,
and the main research findings about Claude Code. Each entry says what happened, why it matters, and
what to do now.

Related records:

- [`prds/02-wave-plan.md`](../../prds/02-wave-plan.md): the plan and its dated status and decision log.
- [`docs/research/README.md`](../research/README.md): index of every study.
- [`docs/tui/claude-code-parity.md`](../tui/claude-code-parity.md): the parity matrix (WP1–WP12).

## 1. Owner decisions that shape the design

| Decision | Consequence |
|---|---|
| **Feature parity with Claude Code is the top priority.** | Parity work packages (WP1–WP12) are scheduled first. Wave 7 (workflows) is deferred. |
| **The final parity gate is visual.** The craft TUI runs side by side with Claude Code in tmux, row by row through the parity matrix. | Unit tests are not enough. `docs/tui/parity-verification.md` will hold the captures and verdicts. |
| **Every session is equivalent to every other session.** Subagents, child sessions and child workflows are never narrowed, attenuated or clamped against their parent: not tool permissions, permission mode or budgets. A child inherits what it leaves unset and keeps what it sets. This is not a security issue. | The attenuation fix was reverted. Budget clamps in `spawn_child`, `overlay_on` and the delegation adapter were removed. Every mention of narrowing was removed from the PRDs and docs. Depth, concurrency and fan-out limits remain, as resource limits. An agent type's own tool set (built-in `explore`/`plan`, custom `tools:`) remains, as in Claude Code. |
| **Skills `allowed-tools` follows Claude Code.** The listed tools are pre-approved while the skill is active; they never restrict the turn. | Deny rules and the user's permission mode still win. The pre-approval is auditable as policy source `skill`. |
| **Modified skills warn, not block.** The default `IntegrityPolicy` is `Warn`. | A skill whose files no longer match `skills-lock.json` shows `modified` and stays usable. |
| **No agenthicc recommendation is adopted.** The agenthicc study was deleted. | Do not cite agenthicc or reintroduce "lessons from agenthicc". |
| **tmux integration was removed from the product.** | tmux is used only as a research and verification harness. |
| **Implementation agents use Fable (Opus when Fable is rate limited); research, study and testing agents use Sonnet.** | Set this per agent; see `CLAUDE.md` §5.3. When the model changes mid-run, agents first write a handoff summary. |
| **Record every research finding in the repository and push after every commit.** | Scratch directories under `/root/.cache` are not authoritative. Source notes, captures and evidence are committed. |

## 2. Parallel development and integration

### 2.1 Worktrees and stale bases
- Every agent works in its own git worktree, on branch `worktree-agent-<id>`.
- Agents must start from a known base. A brief starts with `git reset --hard main`, or with the integration branch when the work depends on unmerged features.
- Branches built on an old `main` drift quickly. Every agent merges `main`, or the integration tag, before its final gates.

### 2.2 Integrate in batches through a dedicated branch
- Merging a dozen feature branches one by one into `main` caused repeated conflicts in the same shared files. A single integration agent works better: it merges the branches in dependency order on its own branch, runs the full gate, and hands back one commit. That commit is tagged (`integration-wave-1`) and other agents merge the tag.
- Expect conflicts in these shared hot spots:
  - protocol method and event-count tests;
  - `Method::ALL` coverage in `craft-client`;
  - the server status table and `docs/api/implementation-status.md`;
  - the event payload inventory;
  - daemon composition (`compose/stack.rs` after the worker split);
  - the `Services` facade and `Ports`;
  - craft-tui registries and insta snapshots;
  - `CHANGELOG.md` and the README crate table.
- Generated files are regenerated, never resolved by hand:
  - `CRAFT_BLESS=1` for the status table and the event inventory;
  - `UPDATE_DOCS=1` for TUI keybinding and command tables;
  - insta snapshots are accepted only for expected diffs.
- Large structural changes, such as moving execution-stack construction into `compose/stack.rs` for `craft-worker`, are the riskiest merges. Merge them early in a batch, and re-apply other branches' wiring inside the new structure.

### 2.3 Numbering collisions
- **ADR numbers.** Parallel branches each picked "the next free ADR number" and collided: 0018 was used twice, and 0016 looked free while it was reserved. Before writing an ADR, check every open branch. Taken so far:
  - 0016 skills
  - 0017 MCP
  - 0018 worker protocol
  - 0019 replay
  - 0020 release packaging
  - 0021 rewind
  - 0022 daemon-wide feed
- **Migration numbers.** Migrations from different branches landed out of order. The runner now applies every missing version by version, so a lower number that lands later is still applied. New work picks a clearly higher number, such as `0010_background`, `0011_hub` or `0020_memory`, and checks every branch.

### 2.4 `Cargo.lock`
AGENTS.md requires committing `Cargo.lock`, and the main agent owns it. Subagents must not commit it; their lockfile changes conflict with each other. The main agent regenerates and commits it after each integration. A stale lockfile on `main` breaks every `--locked` CI job.

### 2.5 Secrets in fixtures
GitHub push protection rejected test fixtures containing token-shaped literals, from the redaction tests. The unpushed history had to be rewritten. Build such literals with `concat!` or at runtime, and scan diffs before merging: `ghp_`, `github_pat_`, `AKIA`, `xox?-`, `sk_live_`, `sk-ant-`, `eyJ`, `BEGIN … PRIVATE KEY`.

### 2.6 Reviewing subagent work
- Read the report and check the diff before merging. Reports are model output.
- Verify that a fix is real by writing a failing test first.
- Confirm that a scope cut was intended.
- Check the doc and code changes against owner decisions. One docs pass removed a non-narrowing requirement ("budget consumption must be observable"); it was restored.

## 3. Build, test and machine constraints

- **Load.** With 10–15 agents compiling, load reached 40–70 on 8 cores. A release build took 72 minutes, a tarpaulin run of `craft-daemon` took 42 minutes, and a full workspace test run took hours. Agents run targeted tests while developing, and run the full gate once, at integration.
- **Disk.** Each worktree's `target/` grew to 4–35 GB. The disk reached 99% full and linkers crashed. Mitigations:
  - delete `target/` in worktrees of finished agents;
  - build with `CARGO_INCREMENTAL=0` when space is tight;
  - give tarpaulin a separate target directory and delete it afterwards.
- **Timing-sensitive tests fail under load** and pass when run alone. Known cases:
  - `animation_frames_stay_within_the_budget`
  - `live_event_delivery_latency_is_within_budget`
  - `latency_targets`
  - `e2e_isolation`
  - `sixty_four_appenders_to_one_session_and_to_many_sessions`
  - `supervisor_restart`

  Report them, rerun them alone, and never weaken them. Making them deterministic is on the hardening list.
- **Coverage.** cargo-tarpaulin 0.35 with the LLVM engine works. Per-crate runs need `--include-files 'crates/<c>/*'`. Do not set `workspace` or `packages` in `tarpaulin.toml`, because command-line `-p` then stops working.
- **Minimum Rust version.** `sqlx` 0.9 needs Rust 1.94, so the declared 1.90 never worked. Measure the minimum version in CI rather than assuming it.

## 4. Safety and operations incidents

### 4.1 A read-only hub viewer stopped ten agents
A research agent was allowed to watch the owner's live coordinating session from the Agent Hub (`claude agents --cwd …`) and send "navigation keys only". Soon after, ten of that session's background agents were reported as "stopped by the user". Stopped agents cannot be resumed, so they had to be relaunched to continue from their saved branches. Navigation-only access to a live session's UI is not safe. The attached view exposes agent and task controls, such as stop and remove.

Rule now: no agent opens, attaches to, peeks at, or sends keys to the owner's real hub or sessions. Hands-on Claude Code research uses only an **isolated** hub, which must be started by the owner.

### 4.2 The isolated research hub
The isolated hub runs in tmux server `craft-ux`, window `ux:hub`, launched by the owner with:
```
CLAUDE_CONFIG_DIR=/root/.cache/craft-ux-research/claude-config
ANTHROPIC_BASE_URL=http://127.0.0.1:18765
ANTHROPIC_AUTH_TOKEN=unused
ANTHROPIC_SMALL_FAST_MODEL=gpt-6-luna
CLAUDE_CODE_AUTO_COMPACT_WINDOW=1050000
CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1
CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK=1
CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS=1
CLAUDE_CODE_TMPDIR=/root/.cache/craft-ux-research/tmp
claude agents --model gpt-6-luna
```

What we learnt running it:
- The auto-mode safety classifier refuses agents launching Claude Code with another config directory. Launches therefore come from the owner (`! …` commands).
- The supervisor spawned by the hub inherits the hub's environment. Changing environment variables means quitting the hub, stopping that supervisor, and relaunching.
- Cross-session messaging needs a writable socket directory. With `/tmp` owned by another user, sessions started without an inbox. `CLAUDE_CODE_TMPDIR` fixes this.
- Sessions dispatched from the hub start in `auto` mode, which fails through the gateway. Probes switch to `manual` or `accept edits` with Shift+Tab inside an attached session.
- Probes are prefixed `craft-ux-probe:` and removed afterwards. Removal keys are sometimes refused by the permission classifier; the owner then clears the probes.
- Owner settings stay untouched. Studies report the `sha256sum ~/.claude/settings.json` before and after.

### 4.3 Permission classifier denials
- Denials such as "Undermining Oversight" or "Security Weaken" appeared for:
  - launching isolated Claude Code configs;
  - sending some keys;
  - a docs change that removed narrowing language, which was owner-directed.
- Agents must stop that line of work and report; they must not work around a denial.
- The coordinator does not perform an action a subagent was denied unless the owner approves it explicitly. Example: the one-line TUI fix for skills was applied only after the owner approved it.

### 4.4 Endpoints
- The local Anthropic-compatible gateway at `127.0.0.1:18765` serves Messages only.
- The OpenAI-compatible LiteLLM proxy at `127.0.0.1:4000/v1` needed `model: anthropic/<id>` and an `api_base` without `/v1`. A wrong route puts the deployment into cooldown.
- Live provider tests stay `#[ignore]`, gated on `CRAFT_LIVE_*` environment variables. Recordings become offline cassettes.

## 5. What we learnt about Claude Code (summary; see the studies)

| Area | Finding | Study |
|---|---|---|
| TUI layout and motion | Conversation-first layout. One shared animation clock; idle means zero paints. Spinner glyph cycle about 1.4 s. | `docs/tui/ux-research.md`, `docs/tui/animation-research.md` |
| Agent Hub | `claude` opens a conversation; `←` on an empty composer backgrounds it and shows the hub. Groups: Needs input, Working, Completed. Subagents are not hub rows. Peek reply steers. Attaching to a permission prompt is required. | `docs/tui/agent-hub-research.md` |
| Subagents | Subagents appear in an agent panel under the prompt (`◯ type (+N) activity … elapsed · tokens`), a `← N agents · M background tasks` footer, and a tasks dialog. A message to a running agent is queued until the next tool round; a message to a finished agent resumes it. Depth 3, about 20 concurrent. | `docs/research/tui/claude-code-subagents.md` |
| Messaging | `ListAgents` and `SendMessage` reach other sessions by name. A received message is framed as "from another session, not from the user" and cannot approve prompts. `notify_when_idle` exists. Agent teams use per-teammate mailboxes. | `docs/research/tui/claude-code-messaging.md` |
| Memory | Two systems. Human `CLAUDE.md` instruction files, loaded in one block (user, project, local, auto-memory index), with imports four deep and nested files loaded on read. Model-written auto memory with a `MEMORY.md` index and typed one-fact files. No dedicated memory tool. No `#` quick-add. | `docs/research/tui/claude-code-memory.md` |
| Monitor and background | Background shells survive their turn. Monitor batches bursts (about 200 lines) and honours `timeout_ms`. Each event or completion starts a turn. | `docs/tui/claude-code-hands-on-journal.md` |
| Parity | 305+ matrix rows across WP1–WP12, with priorities and actions. | `docs/tui/claude-code-parity.md` |
| Other harnesses | Codex, OpenCode and DeepSeek-harness TUI inventories, used for ideas only. | `docs/research/tui/` |
| Skills CLI | `npx skills`: global `universal` installs go to `~/.agents/skills/`, contrary to its docs. The lock hash was reproduced independently. | `docs/research/skills-cli-study.md` |

## 6. Checklist for the next wave

1. Base the work on the latest integration tag. Merge the tag before final gates.
2. Check ADR and migration numbers across every open branch.
3. Do not commit `Cargo.lock` from a subagent.
4. Use no token-shaped literals.
5. Follow the owner decisions in §1, especially session equivalence and parity first.
6. Never touch the owner's live sessions. Use only the isolated hub, started by the owner.
7. Run targeted tests while developing, and the full gate at integration. Report timing flakes without changing them.
8. Commit findings and docs with the code, and push after each commit on `main`.
