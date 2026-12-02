# agenthicc workflow engine study (Wave 7 preparation)

Status: complete (desk study of source; nothing was executed).
Date: 2026-12-02.
Feeds: `prds/05-workflows.md`, `prds/02-wave-plan.md` Wave 7 (steps 7.0 to 7.6), the future
`workflow-engine` ADR.


> **Owner decision (2026-12-02):** every session is equivalent to every other session. Child sessions, subagents and child workflows are not narrowed or clamped against their parent. G5 is not a bug, and the capability-intersection and "capability ceiling" recommendations in this study are withdrawn. Per-phase or per-agent-type tool sets chosen by a definition remain possible.

## Scope, method and evidence conventions

This study reads the Python project **agenthicc** (local checkout, read-only) to find out what a
mature workflow engine for a coding agent actually does, where it is strong, where it is fragile,
and what Craft should copy, change or avoid. It then maps PRD 05 onto the primitives Craft
already has and proposes a Wave 7 plan.

* Reference: `/root/python_projects/agenthicc`, git `0effd745` (merge of PR #113). Nothing was
  run, installed or modified there.
* Citation form: **`ah:<path>:<line>`** where `ah:` is `/root/python_projects/agenthicc/src/agenthicc/`
  (for example `ah:workflows/plugin.py:192`). Line numbers are valid at `0effd745` and may drift.
  Paths without the `ah:` prefix are Craft paths relative to the repository root.
* Evidence labels (same vocabulary as `docs/research/README.md`): **Source** (read in code at a
  cited path), **Documented** (agenthicc's own docs, cited), **Inferred** (a consequence of
  the code that was not observed running), **Recommendation** (this study's proposal).
* Maturity labels in the §2 table: **Mature** (implemented, exercised by built-ins and tests),
  **Partial** (works for some workflows or paths), **Weak** (present but fragile or
  inconsistent), **Absent**.
* agenthicc's own audit, `/root/python_projects/agenthicc/docs/reference/workflow-review.md`
  (cited as `ah-doc:workflow-review.md`), is used as secondary evidence; it states which of its
  findings are still open.
* agenthicc facts are never used as Craft requirements. They are precedents. Where PRD 05 and Craft's
  architecture rules disagree, §5.3 says so and proposes a resolution.

## Key findings

1. **The "declarative" engine is the least used part.** All twelve built-in workflows register a
   plugin whose `build_runner` returns a hand-written state machine (`ah:workflows/registry.py:38-100`,
   `grep 'def build_runner'` over `ah:workflows/*/definition.py` and `runner.py`). The generic
   phase-graph runner (`ah:workflows/default/runner.py`, 1,078 lines) serves user-authored simple
   workflows; the flagship `code_plan` keeps a `phases` list that its runner largely ignores
   (`ah-doc:workflow-review.md` A1, status "Open"). Craft must make the declarative form
   expressive enough for `code_plan`, or it will repeat this split.
2. **Definitions are Python code, not data.** `WorkflowPlugin` is a class with class attributes
   (`ah:workflows/plugin.py:452-476`); user and project workflows are imported and executed
   (`ah:workflows/loader.py:58-171`), gated only by a file-hash trust list
   (`ah:plugins/trust.py:193-205`). Craft's PRD forbids arbitrary code in definitions (§2.3); the
   definition should be validated data plus references to registered deciders.
3. **Phase completion by validated control-tool call (not prose) is the core pattern and it works.**
   Phases end when the model calls a CONTROL-capability tool (`finalize_plan`,
   `mark_execute_complete`, `approve_review`, ...); the runner never parses "done"
   (`ah:workflows/plugin.py:63-123`, `ah:workflows/default/runner.py:719-818`). But the signal is an
   in-process `asyncio.Event` plus a dict (`ah:workflows/default/runner.py:595-620`), so a crash
   loses it. In Craft the signal must be a durable record.
4. **Durability is checkpoint-file based and carefully fail-closed.** One atomic JSON file per run
   with a monotonic revision and content hash (`ah:runners/workflow_checkpoint_store.py:132-182`,
   `ah:workflows/checkpoint.py:768-809`), a recovery coordinator with ~15 refusal codes
   (`ah:runners/workflow_recovery.py:847-1016`), and a finalizer that turns nearly every failure
   into a resumable pause (`ah:runners/workflow_handle.py:849-991`). This is the best part of the
   engine and the PRD's §14 reads like a transcription of it.
5. **The checkpoint is not atomic with the rest of the history.** Run state, the conversation
   journal and the kernel event log are three separately written files
   (`ah:runners/workflow_handle.py:1081`, `ah:memory/journal.py:1-30`, `ah:kernel/processor.py:73-115`).
   The recovery check is only "journal cursor >= checkpoint cursor" (`ah:runners/workflow_handle.py:1201-1202`).
   Craft's `WriteBatch` (state + events in one transaction, `crates/craft-application/src/ports/uow.rs:1-40`)
   removes this class of problem and should be the commit primitive for every workflow transition.
6. **Human steps are not durable.** Approval is an awaited in-process request
   (`ah:workflows/default/runner.py:966-974`, `ah:workflows/code_plan/phase_tools.py:109-165`);
   a crash while waiting re-asks the person after resume. Several paths **auto-approve when no
   approval service exists** (`ah:workflows/default/runner.py:947-955`,
   `ah:workflows/code_plan/phase_tools.py:109-118`) while the headless service denies
   (`ah:runners/headless.py:135-169`): inconsistent and fail-open in places. Craft already has
   durable approvals (ADR 0014) and must make gates durable run state with an explicit headless policy.
7. **Retry budgets are well designed but reset on resume, and some loops are unbounded.** The
   idle-versus-working attempt split driven by runtime events (`ah:workflows/phase_attempts.py:37-194`)
   is worth copying. `mark_resuming` restores the attempt budget (`ah:runners/workflow_handle.py:709-721`),
   the `execute`/`review` loop is unbounded unless `max_total_phase_runs` is set (default 0,
   `ah:workflows/plugin.py:469`) and `goal_flow` verification loops "unbounded"
   (`ah:workflows/goal_flow/runner.py:6`, `:2111`). PRD 05 §10.3 requires hard ceilings that survive restarts.
8. **There is no workflow-level time or cost budget and no phase deadline.** A grep for
   `deadline|max_duration|wall_clock` in `ah:workflows/` finds only the question tool's timeout; only
   turn-limits (`ah:workflows/plugin.py:239`) and transport retry bounds (`ah:runners/retry.py:1-30`)
   exist. Craft already has `Budgets` and usage accounting and can do better.
9. **Nested workflows are in-memory, foreground, one running frame.** `WorkflowStack` is pure and
   in-memory with depth 4 and re-entrancy refusal (`ah:runners/workflow_stack.py:309-451`); durability
   comes from per-run checkpoints and a `return.json`; agent entry is a turn-end handoff with a
   deduplicated pending call (`ah:workflows/stack_tools.py:259-337`). The shape (suspend parent, bounded
   return packet with a stable delivery key, policy narrowing) maps cleanly onto durable run rows.
   Parallel child workflows do not exist; parallelism goes through worktree workers and subagent pools.
10. **The schedule subsystem is the cleanest precedent for PRD §19.** SQLite revisions, deterministic
    occurrence ids (`uuid5` of schedule, revision and due time), a durable `PREPARING` state, adoption
    of the deterministic session id after a crash and coalescing policies
    (`ah:schedules/scheduler.py:93-240`, `ah:schedules/store.py:37-97`). Craft's `workflow_run.start`
    only needs an occurrence idempotency key.

---

# 1. agenthicc architecture overview

## 1.1 Shape and size

agenthicc's own architecture note says the engine is small and most of `workflows/` (about 42,000
lines) is the built-in workflows (`/root/python_projects/agenthicc/architecture/07-workflows.md:3-9`,
Documented). The engine proper is roughly: `plugin.py` (619), `default/runner.py` (1,078),
`phase_lifecycle.py` (466), `phase_attempts.py` (236), `checkpoint.py` (1,067), `registry.py` (350),
`loader.py` (215), `stack_tools.py` (383), and, outside `workflows/`, `runners/workflow_handle.py`
(1,296), `runners/workflow_recovery.py` (1,016), `runners/workflow_checkpoint_store.py` (601),
`runners/workflow_stack.py` (563). The largest built-ins are `reconstruct_site/phase_impl.py` (5,133)
and `make_book/runner.py` (3,460), `goal_flow/runner.py` (2,758) (Source: `wc -l`).

## 1.2 Component diagram

```mermaid
flowchart TB
    subgraph Definition["Definition and discovery"]
        PLUG["WorkflowPlugin class<br/>PhaseSpec list, WorkflowInvocation<br/>plugin.py:192-476"]
        REG["WorkflowRegistry<br/>lazy builtin descriptors + user/project dirs<br/>registry.py:38-300"]
        LOAD["loader.py<br/>imports .py / package, trust-gated<br/>loader.py:58-171"]
        PLUG --> REG
        LOAD --> REG
    end

    subgraph Dispatch["Session-owned dispatch"]
        STACK["WorkflowStack (pure, in memory)<br/>frames, depth 4, return queue<br/>workflow_stack.py:309-563"]
        TOOLS["WorkflowToolScope<br/>list_workflows / workflow_status / enter_workflow<br/>stack_tools.py:116-383"]
        SESSION["TUI session / run_headless_workflow<br/>runners/headless.py:277-470"]
        SESSION --> STACK
        TOOLS --> STACK
    end

    subgraph Run["Run execution"]
        HANDLE["WorkflowRunHandle<br/>lifecycle, phase cursor, claim, failure finalizer<br/>workflow_handle.py:285-1296"]
        GEN["Generic WorkflowRunner<br/>default/runner.py (declarative phases)"]
        CUSTOM["Custom runners (state-machine enums)<br/>code_plan, goal_flow, create_workflow, ..."]
        LIFE["phase_lifecycle.py + phase_attempts.py<br/>boundaries, cursor reconcile, attempt budgets"]
        GEN --> LIFE
        CUSTOM --> LIFE
        HANDLE --- GEN
        HANDLE --- CUSTOM
    end

    subgraph Turn["Phase turn (shared agent runtime)"]
        PT["run_phase_turn -> _run_agent_turn<br/>workflow_phase_subagents.py:133-178"]
        POOLS["PhasePools / PhaseOwner<br/>subagents/phase.py"]
        CTRL["CONTROL-capability phase tools<br/>asyncio.Event + dict<br/>code_plan/phase_tools.py"]
        PT --- POOLS
        PT --- CTRL
    end

    subgraph Persist["Persistence (files + SQLite)"]
        CK["WorkflowCheckpointStore<br/>checkpoint.json, return.json, .claim, recovery-error.json"]
        JR["ConversationJournal (JSONL, fsync)<br/>turn markers, tool ledger"]
        KL["Kernel event log (JSONL) + reducer<br/>WorkflowRun*/workflow_frame_* events"]
        MAN["ManifestStore (parallel worktrees)"]
        SCH["Schedule store (SQLite)<br/>occurrences, revisions"]
        BG["BackgroundStore + Supervisor<br/>(SQLite index + JSONL)"]
    end

    REC["WorkflowRecoveryCoordinator<br/>workflow_recovery.py:418-1016"]

    REG --> SESSION
    SESSION --> HANDLE
    GEN --> PT
    CUSTOM --> PT
    HANDLE --> CK
    PT --> JR
    SESSION --> KL
    CUSTOM --> MAN
    SCH --> BG
    BG --> SESSION
    CK --> REC
    JR --> REC
    REC --> HANDLE
```

All file names above are under `ah:` (`workflows/`, `runners/`, `subagents/`, `kernel/`, `schedules/`,
`background/`, `worktrees/`).

## 1.3 How the pieces cooperate (one run, Source)

1. The session owner creates the durable identity before any runner runs
   (`ah:workflows/base_runner.py:21-24`, `ah:runners/workflow_handle.py:373-407`): a
   `WorkflowRunHandle` with run id, frame id, plugin fingerprint and a bootstrap context with
   `context_ready=False`; the runner must attach its typed context **before its first provider or tool
   call** (`ah:workflows/base_runner.py:11-24`).
2. The registry resolves the plugin class (lazy import for built-ins, `ah:workflows/registry.py:131-160`);
   `build_runner(config, mode_manager)` returns a generic or custom runner
   (`ah:workflows/plugin.py:514-527`).
3. Each phase entry calls `handle.update_phase(...)`, which allocates a fresh `phase_invocation` uuid
   for the visit and writes a checkpoint (`ah:runners/workflow_handle.py:580-622`).
4. The phase runs one or more ordinary agent turns through `run_phase_turn` -> `_run_agent_turn`
   (`ah:workflows/default/runner.py:507-537`). Role prompt + framework text + "transition tools"
   block are placed in the dynamic prompt region (`ah:workflows/default/runner.py:539-716`).
5. The model ends the phase by calling a transition tool, which writes into a dict and sets an
   `asyncio.Event` (`ah:workflows/code_plan/phase_tools.py:60-360`). If the turn ends without it, the
   runner loops with a reminder up to `max_iterations` (default 10)
   (`ah:workflows/default/runner.py:719-818`) or, in custom runners, `PhaseAttempts`
   (`ah:workflows/phase_attempts.py:74-194`).
6. The runner computes the next phase (`_determine_transition`,
   `ah:workflows/default/runner.py:1065-1071`), stores the output in the typed context and writes a
   boundary checkpoint (`ah:workflows/default/runner.py:403-410`,
   `ah:workflows/phase_lifecycle.py:234-375`) before the next phase starts.
7. Exceptions leave the runner and reach one failure boundary,
   `WorkflowRunHandle.finalize_failure`, which classifies and persists a resumable `paused`
   disposition (`ah:workflows/base_runner.py:11-24`, `ah:runners/workflow_handle.py:849-991`).
8. Resume = recovery coordinator validates and claims, `from_checkpoint` rehydrates, the runner's
   `resume(context)` continues from the saved cursor (`ah:runners/workflow_recovery.py:697-811`,
   `ah:workflows/default/runner.py:130-195`).

## 1.4 Related subsystems the engine leans on

| Subsystem | Role for workflows | Evidence |
|---|---|---|
| Conversation journal | Append-only fsync'd JSONL of messages, turn lifecycle markers, step commits and completed tool results; folded back into memory on restart | `ah:memory/journal.py:1-30`, `:1684-1688` |
| Durable idempotency ledger | Completed tool results keyed by canonical `(tool name, input)`, seeded on resume so finished side effects are replayed, not repeated | `ah:runners/durable_ledger.py:1-66`, `ah:runners/run_coordinator.py:46-69` |
| Kernel event log | JSONL of events reduced into `AppState`; workflow run/phase/frame events are projections for UI and audit, not the recovery authority | `ah:kernel/processor.py:112-250`, `ah:kernel/reducer.py:213-338` |
| Session lease | Outer exclusive ownership of a session by one process | `ah:runners/session_lease.py:1-12` |
| Subagent phase pools | Subagent pools are owned by `(conversation, run, frame, phase, invocation)` and gate phase transitions | `ah:subagents/phase.py:26-60`, `ah:runners/workflow_phase_subagents.py:48-130` |
| Background supervisor | Durable background sessions run as worker subprocesses; used by schedules and `parallel_code_plan` | `ah:background/supervisor.py:1-50`, `ah:workflows/parallel_code_plan/runner.py:1-30` |
| Worktree manifests | Per-orchestration JSON manifest (lock + fsync + replace) for parallel workers | `ah:worktrees/store.py:1-60` |

---

# 2. Feature inventory

Maturity is relative to what PRD 05 needs, not to agenthicc's own bar.

## 2.1 Definition, registry and authoring

| Feature | How agenthicc does it | Evidence | Maturity |
|---|---|---|---|
| Definition format | A Python class `WorkflowPlugin` with class attributes `name`, `description`, `phases: list[PhaseSpec]`, `invocation`, `mode_bindings`, `max_total_phase_runs`. No DSL or data file. Mutable class-level list defaults are a known open finding. | `ah:workflows/plugin.py:452-476`; `ah-doc:workflow-review.md` A8 (Open) | Mature (as code) |
| Phase spec | Frozen dataclass: role (`agent_type`), prompt override, `mode_override`, capability allow-list, `max_turns`, `output_schema`, `next`, `on_reject`, `on_error` (reserved, unused), `max_iterations`, `require_explicit_completion/review/plan_finalization`, `parallel_with`, terminal wait policy, command lifecycle and gates. Many flags are honoured only by specific runners. | `ah:workflows/plugin.py:192-319`; `ah-doc:workflow-review.md` A1/D3 (Open) | Partial |
| Parameters | `WorkflowParams` dataclass subclasses populated from TOML, `--set` or env; base class only offers per-phase model overrides. Parameter names are introspected from dataclass fields for the agent inventory. No schema, no types beyond Python annotations, no provenance. | `ah:workflows/plugin.py:143-167`, `ah:workflows/stack_tools.py:212-233` | Partial |
| Registry and discovery | Built-ins are import-free descriptors resolved lazily; user (`~/.agenthicc/workflows`) and project (`.agenthicc/workflows`) directories scanned for `<name>.py` or packages with `runner.py`; one entry per name; `source` and `path` kept as provenance. | `ah:workflows/registry.py:38-137`, `:267-300` | Partial |
| Duplicate resolution | Later source wins by registration order; a project workflow overriding a built-in only logs a warning. No shadowing report to the user. | `ah:workflows/registry.py:106-129` | Weak |
| Trust of external definitions | Python files must be in a sha256 trust list (`agenthicc trust add`), checked per file before import; pending authored packages are invisible. Trusted code then runs in-process with full power. | `ah:workflows/loader.py:58-110`, `ah:plugins/trust.py:193-205` | Partial |
| Versioning | `workflow_fingerprint` hashes only topology (phase names, `next`, `on_reject`) plus `invocation`; checkpoints store it; a mismatch refuses resume. Prompts, tools, caps and limits are not covered. No version history, migration or rollback. | `ah:workflows/checkpoint.py:620-632`, `ah:runners/workflow_recovery.py:862-866` | Weak |
| Authoring workflow | `create_workflow`: run-owned authoring lease and package manifest, pending marker hides the package from discovery until validation, approval, trust record and fingerprint revalidation; sandboxed smoke tests; repair budget. | `ah:workflows/create_workflow/authoring.py:1-50`; checkpoint codec checks `ah:workflows/checkpoint.py:424-611` | Mature |

## 2.2 Execution model

| Feature | How agenthicc does it | Evidence | Maturity |
|---|---|---|---|
| Step kinds | (a) agent phase: one or more agent turns; (b) human phase (`agent_type="human"`): approval request, no agent turn; (c) parallel group via `parallel_with`; (d) nested workflow via `enter_workflow`; (e) subagent pools launched inside a phase; (f) worktree worker fan-out in `parallel_code_plan`; (g) arbitrary Python in custom runner methods. There is no separate "tool step" or "code step" type in the declarative form. | `ah:workflows/default/runner.py:578-579`, `:293-343`, `:944-983`; `ah:workflows/stack_tools.py:374-383`; `ah:runners/workflow_phase_subagents.py:133-178`; `ah:workflows/parallel_code_plan/runner.py:36-57` | Partial |
| Generic runner | Walks `phases` from `first_phase` using `_determine_transition`, per-phase `max_iterations`, optional global cap, parallel groups, command gates, resume by `next_phase` or walking completed outputs. | `ah:workflows/default/runner.py:199-503` | Partial (used by no built-in) |
| Custom runners | Subclass `BaseWorkflowRunner` with `run()` and `resume(context)`; own enum state (`CodePlanState`), typed context dataclass, codec hooks. `GoalFlowRunner` subclasses `CodePlanRunner` (declared type debt). | `ah:workflows/base_runner.py:8-51`, `ah:workflows/code_plan/state.py:13-56`, `ah:workflows/goal_flow/runner.py:17-20`, `:959` | Mature, heavy |
| Phase completion | Model calls a CONTROL-capability tool; the runner reads an `asyncio.Event` and dict. Prompt block lists the legal transition tools and states that prose never advances a phase. | `ah:workflows/plugin.py:54-123`, `ah:workflows/default/runner.py:595-638`, `:831-942` | Mature (in-memory) |
| Transitions | `next`, `on_reject` when `approved is False`, and a `__next_phase__` metadata override. No conditions, expressions or named outcomes; `on_error` unimplemented. | `ah:workflows/default/runner.py:1065-1071`, `ah:workflows/plugin.py:245-252` | Weak |
| Branching | Approve/reject branch; anything richer is custom runner code. Review verdict may also come from a regex on `<review>` tags (older path). | `ah:workflows/plugin.py:426-446` | Weak |
| Loops and bounds | `on_reject` loops; per-phase `max_iterations` (hard failure when exceeded); global `max_total_phase_runs` default 0 (unbounded). | `ah:workflows/default/runner.py:230-274`, `ah:workflows/plugin.py:254-258`, `:469` | Partial |
| Parallelism in a graph | `parallel_with` runs peers with `asyncio.gather` sharing one memory; any gate error fails the run. | `ah:workflows/default/runner.py:293-343`, `ah:runners/workflow_phase_subagents.py:34-45` | Partial |
| Fan-out / fan-in | `parallel_code_plan`: planner builds a task graph with tools, workers run in isolated git worktrees through the background supervisor, coordinator collects and integrates, durable manifest. `goal_flow`: dynamic work list with stable ids, receipts, skip/postpone/insert. | `ah:workflows/parallel_code_plan/phase_tools.py:16-213`, `ah:worktrees/store.py:1-60`, `ah:workflows/goal_flow/runner.py:258-295`, `ah:workflows/phase_plan.py:1-40` | Partial |
| Data passing | Typed context per runner; generic `WorkflowContext.phase_outputs` (text, structured, approved, metadata); next phase prompt gets a context block with first 200 chars of each prior output; the conversation is shared across phases. | `ah:workflows/plugin.py:325-420`, `ah:workflows/default/runner.py:1073-1075`, `:83-87` | Partial |
| Structured output | Schema names (`plan`, `review_result`, `free_text`) parsed with regex tags; superseded by tool arguments. | `ah:workflows/plugin.py:426-446` | Weak |
| Prompt/cache discipline | Stable workflow prefix vs dynamic phase region; checkpoints record redacted cache fingerprints. | `ah:workflows/default/runner.py:673-682`, `ah:workflows/checkpoint.py:672-678` | Mature (agenthicc-specific) |

## 2.3 Human interaction, permissions, nesting, agent entry

| Feature | How agenthicc does it | Evidence | Maturity |
|---|---|---|---|
| Approval gates | `ApprovalBroker.request_approval` awaits an in-process event; plan approval tool returns approved/feedback and a chosen execution mode (Safe/Yolo). Not persisted; a crash re-asks. | `ah:workflows/code_plan/phase_tools.py:60-165`, `ah:workflows/default/runner.py:966-974` | Weak (not durable) |
| Headless gates | Headless approval service denies by default; but a human phase with no service auto-approves and the plan-approval tool auto-approves when `approval_svc is None`. | `ah:runners/headless.py:135-169`; `ah:workflows/default/runner.py:947-955`; `ah:workflows/code_plan/phase_tools.py:109-118` | Weak (inconsistent) |
| User input | `ask_user` tool with typed questions, recommended answers and a deadline; a timeout is not an answer. Cancelled when no broker. | `ah:workflows/code_plan/phase_tools.py:392-430`, `:448-580` | Partial |
| Capability policy | Per-phase `allowed_capabilities` intersected with the session mode's blocked capabilities when tools are offered; child workflow policy is `parent.restrict_by(blocked = caps not used by any child phase)`; Plan-mode parent rejects children with write phases. | `ah:workflows/default/runner.py:1024-1063`, `ah:runners/workflow_stack.py:74-84`, `:439-447` | Mature |
| Nested workflows | Frames with ids, depth limit 4, re-entrancy refusal, suspend parent (`awaiting_child`), bounded `WorkflowReturn` (summary 2,000 chars, 16 outputs of 1,000, artifacts), delivery key `return:<parent_frame>:<child_run>` for exactly-once parent notification, abandon/pause/resume. | `ah:runners/workflow_stack.py:25-563` | Mature (foreground only) |
| Agent invocation | `list_workflows`, `workflow_status`, `enter_workflow`; request accepted only if the workflow is `agent_callable`, parent allows children, headless forbids `interactive`, depth/cycle/ceiling pass, Safe mode asks the human; the call is deferred to the end of the turn (turn-boundary handoff). | `ah:workflows/stack_tools.py:31-383` | Mature |

## 2.4 State, persistence, recovery, failures

| Feature | How agenthicc does it | Evidence | Maturity |
|---|---|---|---|
| Run state model | `WorkflowLifecycle`: running, pausing, paused, resuming, complete, failed, discarded. Mutated through methods (`request_pause`, `mark_paused`, `mark_resuming`, `mark_terminal`) with partial guards; no transition table (background sessions do have `legal_transition`). | `ah:runners/workflow_handle.py:40-48`, `:689-750`; `ah:background/model.py:188` | Partial |
| Checkpoint | One JSON document per run: identity, phase cursor, iteration, `phase_invocation`, journal cursor, context payload, plugin fingerprint, topology fingerprint, provider profile, workspace root, failure metadata, `phase_progress` counters, `content_hash`, schema version 2 with upgrade from 1. | `ah:workflows/checkpoint.py:635-818` | Mature |
| Context codec | Framework encodes exactly three context types by a type switch; any other context needs `checkpoint_context_to_payload` / `from_payload` hooks and is **unresumable by default** (hook returns `None`). | `ah:workflows/checkpoint.py:301-348`, `:357-617`; `ah:workflows/plugin.py:557-584` | Partial |
| Atomic persistence | tmp file + fsync + `os.replace` + directory fsync; revision must not go backwards; same revision with different bytes is rejected. | `ah:runners/workflow_checkpoint_store.py:132-182` | Mature |
| Phase-entry and boundary checkpoints | Phase entry (`phase_started`), after the transition choice, after counters, paused, terminal; boundary dedup marker in the typed context. | `ah:runners/workflow_handle.py:580-622`, `ah:workflows/default/runner.py:403-410`, `ah:workflows/phase_lifecycle.py:234-375` | Mature |
| Resume | Recovery coordinator inspects all runs of a session, validates (plugin loaded, fingerprint, topology, phase index, context decodes, identity, cursor, provider profile, workspace), selects, claims, reloads the latest bytes, repairs the conversation tail, rehydrates; refuses to start a replacement run. | `ah:runners/workflow_recovery.py:432-811`, `:847-1016` | Mature |
| Ownership | Session lease (outer) + per-run `.claim` file holding pid, host, process start token, installed by hard link so it is never half-written; reclaimed only when the owner is provably dead; unknown/foreign owners count as live. Local machine only; no fencing token on writes. | `ah:runners/workflow_checkpoint_store.py:415-473`, `:566-573`; `ah:runners/process_lease.py:210-250`; `ah:runners/session_lease.py:1-12` | Partial (local) |
| Failure classification | 15 stable kinds; two independent axes: provider-request `retryable` and workflow `resumable`; HTTP 4xx (not 429) non-retryable; history-malformed class. | `ah:runners/workflow_handle.py:56-73`, `:178-272` | Mature |
| Failure finalization | One idempotent finalizer: valid typed context -> `paused` with failure kind as `pause_reason`; save retried once; on persistent write failure return to the last on-disk checkpoint; terminal `failed` only with no resume point. | `ah:runners/workflow_handle.py:849-991` | Mature |
| Retries / attempts | `PhaseAttempts`: idle attempts (no tool/file event) default 5, max 20; working attempts allowed 3x idle; progress read from conversation events `tool_complete`/`file_modified`; reminder text depends on whether work happened; exhaustion asks the human (continue/skip/stop), headless = stop. | `ah:workflows/phase_attempts.py:37-236` | Mature |
| Transport retry | Separate layer: bounded retries, jitter, total-duration cap, memory snapshot/restore, side-effect reset hooks. | `ah:runners/retry.py:1-60` | Mature |
| Timeouts | No phase or workflow deadline; question timeout only. | grep of `ah:workflows/` | Absent |
| Budgets | Per-phase `max_turns` only; the usage ledger exists on the config but workflows do not enforce cost/token limits. | `ah:workflows/plugin.py:239`, `ah:workflows/config.py:82` | Absent |
| Cancellation / pause | Esc = cooperative cancel with a pause flag: if `is_pause_requested()` the run becomes `paused`, otherwise a cancelled turn marks it `failed` in the projection (but the finalizer still keeps it resumable). | `ah:workflows/default/runner.py:442-449`, `ah:runners/workflow_handle.py:689-707` | Partial |
| Tool side-effect safety on resume | Completed tool results are replayed from the ledger; a tool that started but did not record a result has no record and is simply run again. There is no side-effect class or "started" marker. | `ah:runners/durable_ledger.py:46-66`, `ah:memory/journal.py:85-110` | Weak (Inferred) |

## 2.5 Scheduling, background, observability, testing

| Feature | How agenthicc does it | Evidence | Maturity |
|---|---|---|---|
| Scheduling | Separate subsystem: schedules with revisions, recurrence once/interval/cron, timezone, coalescing (`skip`, `queue_one`, `allow_bounded`), occurrence state machine, repository root and permission ceiling stored with the schedule. | `ah:schedules/model.py:12-100`, `ah:schedules/store.py:37-97` | Mature |
| Occurrence idempotency | Occurrence id is `uuid5(schedule id, revision, due time)`; the session id is derived from it; `PREPARING` is durable; dispatch serialized by an inter-process lock; after a crash the same session id is adopted rather than launching a duplicate. | `ah:schedules/scheduler.py:93-101`, `:150-170`, `:229-330` | Mature |
| Background execution | Workflow runs execute headlessly through the same `execute_workflow`; background workers are supervised subprocesses with queue states. | `ah:runners/headless.py:277-300`, `ah:background/supervisor.py:1-50` | Mature |
| Observability | Kernel events `WorkflowRunStarted`, `WorkflowPhaseStarted/Completed`, `WorkflowRunCompleted/Paused/Resumed/Discarded`, `workflow_frame_pushed/state_changed/returned`, `workflow_return_delivered`; status-line projection `WorkflowProgress` (attempt n of m, paused vs stopped). No per-attempt or transition ids; no metrics catalog found. | `ah:kernel/reducer.py:213-338`, `ah:kernel/events.py:21-37`, `:78-79`, `ah:workflows/plugin.py:376-394` | Partial |
| Tests | Parametrised "every built-in resumes from its own checkpoint" test; checkpoint write-failure suite; topology tests; stack tests; cassette replay (ordered recorded model responses, hermetic tool stubs). Crash is simulated only after the **first** phase boundary. | `/root/python_projects/agenthicc/tests/integration/test_builtin_workflow_resume_prd279.py:1-31`, `tests/unit/test_checkpoint_write_failure_prd279.py`, `ah:testing/cassette.py:1-60`, `ah:testing/replay_transport.py:1-16`, `ah:testing/replay_tools.py:1-30` | Partial |
| Replay | Cassette = recorded `transport.complete()` calls replayed open-loop in index order; no run timeline, no comparison, no checkpoint branching. | `ah:testing/cassette.py:46-62`, `ah:testing/replay_tools.py:1-30` | Partial |

---

# 3. Durability and failure semantics

## 3.1 What is persisted, where, and how

| Artifact | Format and location | Writer | Atomicity | Authority for |
|---|---|---|---|---|
| Workflow checkpoint | `~/.agenthicc/sessions/<session>/workflows/<run>/checkpoint.json` | `WorkflowRunHandle.save_checkpoint` | tmp + fsync + `os.replace` + dir fsync; revision monotonic; sha256 `content_hash` | Resume point (phase, iteration, typed context, fingerprints) |
| Return packet | `.../<child run>/return.json` | `WorkflowCheckpointStore.save_return` | atomic publish; identical re-write tolerated, conflicting rejected | Child-to-parent result |
| Run claim | `.../<run>/.claim` | `acquire_claim` | fully written temp file hard-linked into place | Exclusive resume ownership (local) |
| Failure fallback | `.../<run>/recovery-error.json` | `save_recovery_error` | atomic, bounded to 32,000 bytes, field allow-list | Diagnostic; may name the checkpoint revision that is still a valid resume point |
| Conversation journal | `.../conversation-journal.jsonl` | `ConversationJournal` writer thread | append + fsync; a corrupt trailing line is skipped on fold | Messages, turn start/step/commit/terminal markers, completed tool results |
| Kernel event log | JSONL via `EventProcessor` | single consumer loop | appended on a dedicated thread; flush on demand; unbounded in-memory queue | UI/audit projection only |
| Schedules | `schedules.sqlite3` | `ScheduleStore` | SQLite transactions, compare-and-swap on revision | Schedule definitions, occurrences |
| Background sessions | JSONL + `index.sqlite3` | `BackgroundStore` | append-only log with compaction, index derived | Background session lifecycle |
| Worktree manifest | `~/.agenthicc/orchestrations/<id>.json` | `ManifestStore` | inter-process lock + tmp + fsync + replace | Parallel worker audit/recovery |

Sources: `ah:runners/workflow_checkpoint_store.py:66-182`, `:184-269`, `:415-473`; `ah:memory/journal.py:1-30`;
`ah:kernel/processor.py:73-115`, `:303-326`; `ah:schedules/store.py:37-97`; `ah:background/store.py:1-40`;
`ah:worktrees/store.py:1-60`.

## 3.2 Write ordering at the boundaries (generic runner; custom runners call the same helpers)

1. **Run creation.** Handle created with `context_ready=False` (`ah:runners/workflow_handle.py:335-338`);
   runner attaches the typed context (`handle.attach_context`) then `update_phase(first)` writes
   the first checkpoint (`ah:workflows/default/runner.py:92-97`).
2. **Phase entry.** `update_phase` allocates a new `phase_invocation` uuid unless it is a resume of the
   same visit, clears per-phase counters and persists `reason="phase_started"`
   (`ah:runners/workflow_handle.py:580-622`).
3. **Phase body.** Turn(s) run; the journal records messages, step commits and completed tool results.
   Counters that must survive a restart are written with `set_phase_counter`, which saves a checkpoint
   immediately (`ah:runners/workflow_handle.py:634-649`).
4. **Phase exit and transition.** Order in the generic runner: output added to the in-memory
   context (`:372`), `WorkflowPhaseCompleted` event emitted (`:388-401`), next phase computed
   (`:403`), then `attach_context` + `persist_checkpoint("phase_transition")` (`:405-410`). Custom
   runners use `checkpoint_phase_boundary`, which dedups a replayed boundary via a marker stored in the
   typed context and also writes an auxiliary journal receipt
   (`ah:workflows/phase_lifecycle.py:234-375`).
5. **Waiting / pause.** `request_pause` -> `pausing`; after the cancel unwinds `mark_paused` and a
   checkpoint; `suspend_for_child` saves a checkpoint and then releases the run claim
   (`ah:runners/workflow_handle.py:689-729`).
6. **Terminal.** `mark_terminal("complete")` then `save_checkpoint("complete")`
   (`ah:workflows/default/runner.py:121-127`).
7. **Failure.** Any exception unwinds to `finalize_failure` (§3.5).

## 3.3 Crash at each boundary

| # | Crash point | State on disk | What a resume does | Evidence | Verdict |
|---|---|---|---|---|---|
| B0 | After identity creation, before the runner attaches its context | Bootstrap checkpoint or diagnostic with `context_ready=False` | Listed as `context_not_ready`; **not resumable**; user must start a new run | `ah:runners/workflow_recovery.py:509-515`; `ah:runners/workflow_handle.py:335-338` | Safe, explicit |
| B1 | After the `phase_started` checkpoint, before any turn output | Checkpoint at phase P, iteration n | Re-enters P; `_resume_phase_invocation` keeps the same `phase_invocation`; attempt counter restored to 1 | `ah:runners/workflow_handle.py:577-578`, `:597-609`, `:709-721` | Safe; budget reset (see P9) |
| B2 | Mid provider stream or tool batch | Journal has `turn_started` with no terminal marker; checkpoint at phase entry | `resume_state()` finds the incomplete turn; ledger seeded with completed tool results; completed tools replayed, in-flight assistant text discarded, unanswered tool tail repaired with synthesized results | `ah:memory/journal.py:1684-1688`, `ah:runners/run_coordinator.py:46-69`, `ah:runners/workflow_recovery.py:762-784` | Completed side effects safe; **in-flight tool may run again** (no started marker, Inferred) |
| B3 | Phase finished in memory, before the transition checkpoint | Checkpoint still at phase P (no output) | `_find_resume_phase` returns P (no output) so the phase is re-run; a `WorkflowPhaseCompleted` event may already be in the kernel log | `ah:workflows/default/runner.py:372-410`, `:469-503` | Window exists; protection is only the conversation history the model sees |
| B4 | During the checkpoint write | Old checkpoint intact; stray temp file | Resumes from the old checkpoint; temp ignored | `ah:runners/workflow_checkpoint_store.py:157-182` | Safe |
| B5 | After checkpoint, before event emit / journal receipt | Checkpoint ahead of event log | Recovery trusts the checkpoint; UI projection lags | `ah:workflows/phase_lifecycle.py:341-369` | Safe, two sources of truth |
| B6 | During pause / `suspend_for_child` after save, before claim release | Paused checkpoint; stale `.claim` of a dead pid | Claim reclaimed because pid is gone or start-token mismatch | `ah:runners/workflow_handle.py:723-729`; `ah:runners/process_lease.py:210-250` | Safe locally |
| B7 | Child finished, return packet not yet delivered | `return.json` written before the kernel digest; delivery key stored in kernel as `workflow_return_delivered` | Parent resumes; delivery key prevents a second synthetic parent turn | `ah:runners/workflow_checkpoint_store.py:86-98`; `ah:runners/workflow_stack.py:288-290`, `:546-555`; `ah:kernel/reducer.py:205-212` | Safe |
| B8 | After last phase, before the terminal checkpoint | Checkpoint says running/resuming at last phase | `_find_resume_phase` returns `None`; resume marks complete | `ah:workflows/default/runner.py:174-181` | Safe (idempotent completion) |
| B9 | While waiting for a human approval | Nothing about the pending approval | Phase is re-entered and the human is asked again | `ah:workflows/default/runner.py:966-974` | **Not durable** |
| B10 | Scheduler dispatch | `PREPARING` occurrence with deterministic session id | Next owner adopts the same session id; no duplicate run | `ah:schedules/scheduler.py:93-101`, `:229-330` | Safe |
| B11 | Process killed with a live claim on another host | Claim with foreign hostname | Treated as **live forever** (never reclaimed automatically) | `ah:runners/process_lease.py:221-229` | Safe but can strand a run |

## 3.4 Idempotency and duplicate prevention

| Mechanism | What it prevents | Evidence |
|---|---|---|
| Run claim (pid + start token) | Two local processes resuming the same run | `ah:runners/workflow_checkpoint_store.py:415-473` |
| Checkpoint revision monotonic, same-revision-same-bytes | Stale writers moving state backwards; conflicting duplicate saves | `ah:runners/workflow_checkpoint_store.py:132-150` |
| Rehydrate reloads latest bytes after claiming | Resuming from a stale picker snapshot | `ah:runners/workflow_recovery.py:706-740` |
| Boundary marker `boundary_key` in typed context | Writing a second checkpoint for the same transition | `ah:workflows/phase_lifecycle.py:278-300` |
| `phase_invocation` uuid per phase visit | Late subagent pool/notice results attaching to the wrong visit | `ah:runners/workflow_handle.py:604-609`, `ah:runners/workflow_phase_subagents.py:86-95` |
| Return delivery key | Second synthetic parent turn for one child return | `ah:runners/workflow_stack.py:288-290`, `:546-555` |
| `enter_workflow` pending-call dedupe | Model repeating the same request in one turn | `ah:workflows/stack_tools.py:271-276` |
| Journal-backed tool ledger | Re-running completed side-effecting tools after retry/resume | `ah:runners/durable_ledger.py:46-66` |
| Goal mutation receipts with revisions | Replaying a goal-list edit | `ah:workflows/goal_flow/runner.py:258-295` |
| Occurrence key `uuid5(...)`, `UNIQUE` column | Duplicate scheduled dispatch | `ah:schedules/scheduler.py:155-170`, `ah:schedules/store.py:72-96` |

## 3.5 Failure semantics

* **Classification.** `classify_workflow_failure` maps an exception chain to one of 15 kinds and sets
  `retryable` (provider request may be re-sent) independently of whether the run is resumable
  (`ah:runners/workflow_handle.py:178-272`). 4xx other than 429 is never retried; unknown errors are
  `workflow_error`, non-retryable.
* **Finalization.** Any ordinary exception becomes `paused` with `pause_reason = failure kind` if a typed
  context exists, regardless of kind ("the exception category is diagnostic only",
  `ah:workflows/base_runner.py:11-24`). A second finalize call is a no-op once a paused/terminal
  disposition is committed (`ah:runners/workflow_handle.py:877-902`).
* **Checkpoint failure.** Save is retried once; on persistent failure the handle goes back to the
  newest on-disk checkpoint and the run stays paused with a diagnostic naming the phase and time
  a resume continues from; only a run with no checkpoint becomes `failed`
  (`ah:runners/workflow_handle.py:936-991`, tests in
  `tests/unit/test_checkpoint_write_failure_prd279.py`).
* **Exhaustion.** `PhaseAttempts` gives up after idle limit (default 5) or 3x working; interactive sessions
  ask continue/skip/stop, headless stops with the reason (`ah:workflows/phase_attempts.py:197-236`).
  `max_iterations` exhaustion marks the run `failed` in the generic runner's projection
  (`ah:workflows/default/runner.py:230-248`).
* **Cancellation.** `CancelledError` with a pending pause request -> paused; otherwise the projection says
  failed and the exception propagates to the finalizer (`ah:workflows/default/runner.py:442-449`).
* **Gates.** Command gates (`require_successful_commands`, `require_readiness`) convert a phase into a
  rejected output from runtime evidence (terminal outcomes), not from model claims
  (`ah:workflows/default/runner.py:985-1020`).
* **Schema evolution.** Checkpoint schema 1 is upgraded on read; unknown schemas are refused
  (`ah:workflows/checkpoint.py:776-818`). A renamed workflow is refused with an explanatory message
  (`:811-814`). No context-level migrations exist.

## 3.6 Observed gaps relevant to Craft

1. The in-memory completion signal and approval (B9, §2.3) are the largest durability holes.
2. A phase's output and its transition are not one atomic step (B3); the generic runner emits the event
   before the checkpoint (`ah:workflows/default/runner.py:388-410`).
3. No side-effect classification of in-flight tools (B2). Craft's `classify_incomplete`
   (`crates/craft-domain/src/entities/recovery.rs:128-160`) is stronger.
4. Resume refills attempt budgets (`ah:runners/workflow_handle.py:709-721`).
5. Checkpoint `save` reads the previous revision and then writes without a lock
   (`ah:runners/workflow_checkpoint_store.py:137-150`); the claim, not the store, is what prevents
   concurrent writers (Inferred).

# 4. Strengths, weaknesses and pitfalls

## 4.1 Strengths worth adopting

| # | Strength | Evidence | Craft takeaway |
|---|---|---|---|
| S1 | **Completion by validated control-tool call**; prompt states that prose never advances a phase; the exact legal tool names are injected per phase | `ah:workflows/plugin.py:63-123`, `ah:workflows/code_plan/definition.py:75-135` | Same contract, but the signal is a durable record written through the fenced gateway |
| S2 | **Fail-closed recovery validation**: plugin loaded, fingerprint, topology, phase index, context decodes, context identity, conversation cursor, provider profile, workspace root, stack links; invalid records stay listed with a code instead of being deleted | `ah:runners/workflow_recovery.py:432-581`, `:847-1016` | Copy the checklist as `RecoveryService` rules for runs (PRD §14.4) |
| S3 | **Single idempotent failure finalizer**; failures become resumable pauses; second observers do not overwrite the first precise cursor; checkpoint write failure falls back to the last good checkpoint | `ah:runners/workflow_handle.py:849-991` | One `WorkflowEngine::fail_run` path |
| S4 | **Two-axis failure model** (request retryable vs run resumable) with a stable vocabulary | `ah:runners/workflow_handle.py:56-73`, `:178-272` | Map to PRD `WorkflowFailureKind` plus a `retryable` flag |
| S5 | **Progress-aware attempts from runtime observations** (tool complete, file modified), not model claims; reminder text differs for "idle" and "working"; hard ceilings (idle 5, max 20, working 3x) | `ah:workflows/phase_attempts.py:37-194` | Evidence source = durable `ToolExecution` / process records of the attempt |
| S6 | **Phase visit identity** (`phase_invocation`) separates visits and binds late subagent notices and pools to the right visit | `ah:runners/workflow_handle.py:604-609`, `ah:subagents/phase.py:26-60` | `PhaseAttemptId` plus `visit` counter |
| S7 | **Phase-scoped counters that survive a restart** (`phase_progress`, max 32, cleared on phase change) | `ah:runners/workflow_handle.py:624-649`, `ah:workflows/checkpoint.py:703-705` | Persist attempt/idle/working counters in the attempt row, never in memory |
| S8 | **Capability narrowing for children** computed from the child's phases; Plan-mode parents refuse children with write phases; depth limit and re-entrancy refusal | `ah:runners/workflow_stack.py:74-84`, `:429-451` | Same rules over `craft-permissions` profiles and run ancestry |
| S9 | **Agent entry is a turn-end handoff** with bounded inventory (40 rows, 6,000 chars), pending-call dedupe, interactive workflows refused in headless, approval in Safe mode | `ah:workflows/stack_tools.py:179-337` | Tool call returns a receipt; the engine acts after the turn settles (PRD §13.2) |
| S10 | **Bounded, versioned child result packet** with stable delivery key | `ah:runners/workflow_stack.py:99-184`, `:288-290` | `WorkflowReturn` document and `return:{parent}:{child}` idempotency key |
| S11 | **Process-identity-aware ownership**, unknown means live | `ah:runners/process_lease.py:210-250` | Principle for worker-loss detection beyond TTL timers |
| S12 | **Schedule occurrence idempotency and revisions** | `ah:schedules/scheduler.py:93-170` | Occurrence idempotency key on `workflow_run.start` |
| S13 | **Staged authoring** with lease, manifest, pending marker, validation, explicit approval | `ah:workflows/create_workflow/authoring.py:1-50` | `create_workflow` built-in (Wave 7.5) |
| S14 | **Tests that enumerate built-ins** and resume each from its own checkpoint; checkpoint write-failure tests; cassette replay with hermetic tool stubs | `tests/integration/test_builtin_workflow_resume_prd279.py:1-31`, `ah:testing/replay_tools.py:1-30` | Generalise to a crash-at-every-boundary harness (§6.9) |
| S15 | **Bounded payloads everywhere** (summary chars, counters, recovery error bytes, inventory) | `ah:runners/workflow_stack.py:110-116`, `ah:runners/workflow_checkpoint_store.py:29` | Size limits as domain validation |

## 4.2 Weaknesses and fragilities

| # | Weakness | Evidence | Consequence |
|---|---|---|---|
| W1 | Definitions are executable Python; two sources of truth when a runner ignores `phases` | `ah:workflows/plugin.py:452-476`; `ah-doc:workflow-review.md` A1, D3 (Open) | No static analysis of the real behaviour; PRD §21.2 graph checks cannot be sound |
| W2 | Declarative runner unused by built-ins; flagship workflows are 1,000 to 5,000-line custom runners | `ah:workflows/registry.py:38-100`; sizes in §1.1 | Maintenance cost; inheritance (`GoalFlowRunner(CodePlanRunner)`, declared type debt) |
| W3 | Transition vocabulary too small (`next`, `on_reject`, `__next_phase__`); `on_error` reserved and unused | `ah:workflows/default/runner.py:1065-1071`, `ah:workflows/plugin.py:251` | Branching requires code |
| W4 | Completion signal and approvals live in process memory | `ah:workflows/default/runner.py:595-620`, `:966-974` | Crash loses the signal; human is re-asked (B9) |
| W5 | Fail-open headless paths (auto-approve when no approval service) next to a fail-closed headless service | `ah:workflows/default/runner.py:947-955`, `ah:workflows/code_plan/phase_tools.py:109-118`, `ah:runners/headless.py:135-169` | Policy depends on which code path asked |
| W6 | Fingerprint covers topology only | `ah:workflows/checkpoint.py:620-632` | A prompt/tool/cap change keeps the same fingerprint; resume silently uses new behaviour |
| W7 | Only "refuse" exists as compatibility strategy; no migration, no old-version pinning | `ah:runners/workflow_recovery.py:862-866` | A definition edit strands paused runs |
| W8 | Context codec is a hard-coded type switch plus opt-in hooks; default is "not resumable" | `ah:workflows/checkpoint.py:315-331`, `:357-617`, `ah:workflows/plugin.py:557-584` | Third-party workflows silently non-resumable |
| W9 | Run state, journal and event log are separate files with no cross-file atomicity | `ah:runners/workflow_handle.py:1081`, `ah:runners/workflow_handle.py:1201-1202` | Reconciliation code (`reconcile_phase_cursor`) needed to heal skew (`ah:workflows/phase_lifecycle.py:387-466`) |
| W10 | Tool side effects: only completed results are recorded; no started marker or side-effect class | `ah:runners/durable_ledger.py:63-66` | Possible duplicate side effect after a crash mid-tool (Inferred) |
| W11 | Attempt budgets reset on resume | `ah:runners/workflow_handle.py:709-721` | A crash loop or repeated resume refills budgets unless the runner opts into `phase_progress` |
| W12 | Unbounded loops by default (`max_total_phase_runs = 0`; goal verify loops) | `ah:workflows/plugin.py:469`, `ah:workflows/goal_flow/runner.py:6`, `:2111` | Contradicts PRD §10.3 hard ceiling |
| W13 | No phase deadline, workflow time budget or cost budget | grep over `ah:workflows/` | Runaway cost only stopped by turn limits |
| W14 | Ownership is local (pid, hostname, process start token); no fencing token; foreign-host claims never reclaimed | `ah:runners/process_lease.py:221-229`, `ah:runners/workflow_checkpoint_store.py:415-473` | Not usable for out-of-process or remote workers |
| W15 | Stack is in memory, one running frame, rebuilt from checkpoints and kernel frame events | `ah:runners/workflow_stack.py:309-340`, `:421-427`, `:377-386` | No parallel child workflows; recovery needs `recovered_workflow_frames` glue |
| W16 | Project workflows silently override built-ins (log warning); trusted code has full process power | `ah:workflows/registry.py:125-127`, `ah:workflows/loader.py:58-110` | Provenance not enforced as policy |
| W17 | Parallel phases share one conversation memory via `asyncio.gather` | `ah:workflows/default/runner.py:293-343` | No isolation, merge, or per-branch failure policy |
| W18 | Regex-tag structured output | `ah:workflows/plugin.py:426-446` | Brittle; use schema-validated tool arguments |
| W19 | Events lack attempt and transition ids; no metric catalog found | `ah:workflows/default/runner.py:345-401` | PRD §25 correlation not possible without redesign |
| W20 | Crash tests only after the first phase boundary | `tests/integration/test_builtin_workflow_resume_prd279.py:1-31` | Boundary windows B2, B3 untested at every point |

## 4.3 Pitfalls to avoid in Craft (rules)

1. **Never hold workflow state, completion signals or approvals in process memory.** Everything an
   `advance` decision depends on must be a row or an event.
2. **One transition, one commit.** Run state, attempt state, chosen transition and its events commit in a
   single `WriteBatch`; checkpoints are written in the same commit, never "after".
3. **One source of truth for behaviour.** The definition that is validated, fingerprinted and shown to
   users must be the definition that executes. Custom behaviour is a registered decider referenced from
   the definition, not a second graph in code.
4. **Fingerprint the whole definition** (prompts, tools, capabilities, limits, transitions, parameters,
   decider id and version), and let a run pin its exact snapshot.
5. **No fail-open defaults.** Headless without an approver pauses or fails per declared policy; it never
   approves.
6. **Budgets are run state.** Attempt, idle, working, visit and cost counters persist and are never
   reset by resume unless a human explicitly resets them (PRD §23.8 "retry budget reset after explicit user decision").
7. **No unbounded loop**, ever: every cycle has a visit limit enforced by validation and runtime.
8. **Do not classify side effects by guessing.** Use the existing `classify_incomplete` rules; a tool that
   began and has no recorded outcome is never silently run again.
9. **Do not let definition sources execute code.** User and project definitions are data; deciders are a
   closed registry.
10. **Do not treat an event as the authority for state** and do not let a timeline be rebuilt from
    heuristics; reuse the session event log and the run rows together.

---

# 5. Mapping PRD 05 to Craft

## 5.1 Craft primitives that already exist

| Primitive | Where (Craft) | Workflow use |
|---|---|---|
| Durable session, one active turn, turn queue and idempotent `turn.start` | `crates/craft-application/src/services/turn.rs:64-139`; `docs/architecture/runtime-supervision.md` §4 | A phase attempt requests one turn with a deterministic idempotency key |
| `TurnAssignment`, `TurnRunner`, `TurnEnd` (completed, failed{retryable}, interrupted, cancelled, `AwaitingApproval`, `NeedsIntervention`) | `crates/craft-runtime/src/seam.rs:29-80` | The execution boundary; the workflow never calls providers or tools itself |
| `RuntimeSupervisor`: leases, fencing tokens, generations, retries (`max_turn_attempts`), crash recovery, shutdown | `docs/architecture/runtime-supervision.md` §2-§11; `crates/craft-domain/src/entities/lease.rs:19-48` | Ownership of every phase turn; retry layer below the workflow |
| `WorkerGateway` fenced writes (`publish_events`, `put_item`, `finish_turn`, `request_approval`, `save_checkpoint`) | `docs/architecture/runtime-supervision.md` §5 | Where a phase-completion signal enters durable state |
| Agent loop with resume matrix and cancellation | `docs/architecture/agent-runtime.md` §3-§8 | Resumes an interrupted phase turn exactly; `classify_incomplete` protects side effects |
| `UnitOfWork` / `WriteBatch` with `Precondition`s and `AppendEvents` | `crates/craft-application/src/ports/uow.rs:1-140` | The commit primitive for every run transition |
| Event store, gapless per-session sequence, durable vs ephemeral, cursors, replay | `docs/architecture/event-architecture.md` §2-§6; `docs/architecture/event-model.md` | Workflow events share the session log; clients resume from the session cursor |
| Transactional outbox + `OutboxRelay` (single consumer: live hub) | `crates/craft-application/src/ports/event_store.rs:281-330`, `crates/craft-application/src/services/relay.rs:1-80` | Basis for a workflow reactor trigger (needs a named consumer, gap G3) |
| `OrchestrationService`: spawn child session + delegation, `collect_result`, `reconcile_delegation_events`, limits | `crates/craft-application/src/services/orchestration.rs:1-60`, `:175`, `:746`, `:851`; `docs/architecture/orchestration.md` | Fan-out branches and "child session" phases |
| `DelegationStatus` state machine | `crates/craft-domain/src/state/delegation.rs:5-24` | Pattern for run/attempt state machines (`state_machine!` macro with matrix tests) |
| Durable approvals (one record, ADR 0014), `ApprovalService`, session `WaitingForApproval` | `docs/adr/0014-approval-flow-integration.md`; `crates/craft-domain/src/entities/approval.rs:163-199` | Human gates (needs a run-bound subject, gap G2) |
| `craft-permissions` engine/broker, grants, modes | `docs/architecture/permissions-and-approvals.md` | Capability intersection; no second permission system |
| `Budgets`, `clamp_to`, usage accounting | `crates/craft-domain/src/entities/session.rs:55-80`; `UsageAccountingGateway` in `docs/architecture/runtime-supervision.md` §12 | Run/phase budget slices and enforcement |
| Checkpoints (`CheckpointKind`, `last_event_sequence`) and snapshots | `crates/craft-domain/src/entities/checkpoint.rs:24-60`; `docs/architecture/event-architecture.md` §7 | Pattern: derivable resume data that never replaces events |
| Replay entities: `ReplayMode` (inspection, deterministic simulation, provider/tool re-execution, branch, comparative), `ReplayManifest`, divergences | `crates/craft-domain/src/entities/replay.rs:27-181` | Workflow replay modes are already named identically |
| Incomplete-operation classification | `crates/craft-domain/src/entities/recovery.rs:77-160` | "Never silently repeat an irreversible side effect" |
| Session fork, idempotency store, retention/redaction | `crates/craft-application/src/services/session.rs:499`; `crates/craft-storage/migrations/0001_initial.sql:540-551` | Branch from checkpoint; occurrence/command idempotency |
| `MockedProvider`, `MockedProviderServer`, scripted turn runners | `crates/craft-provider-testing`, `docs/development/provider-testing.md` | Deterministic simulation and DST tests without credentials |
| `ContextContributor` (size-capped, "cannot grant permissions" block) | `docs/architecture/agent-runtime.md` §7 point 6 | Where phase instructions enter the prompt |
| Agent definitions and profiles (`AgentDefinition`, `AgentProfile`) | `crates/craft-domain/src/entities/agent.rs:21-69`; `crates/craft-runtime/src/agent/profile.rs` | Phase `role` |
| Protocol stub `workflow.list` and `WorkflowInfo`; domain `WorkflowId` name; placeholder `workflows` table | `crates/craft-protocol/src/methods/mod.rs:548`; `crates/craft-protocol/src/dto/catalog.rs:89-100`; `crates/craft-domain/src/names.rs:148-151`; `crates/craft-storage/migrations/0001_initial.sql:597-600` | Starting points; the server answers `NotYet` today (`crates/craft-server/src/status.rs:120`) |

## 5.2 PRD 05 requirement to precedent to Craft design

Notation: **Prec.** = agenthicc precedent (or "none"); the right-hand column is the recommended Craft
design using only primitives from §5.1 unless a gap (G1 to G8, §5.4) is named.

### Definitions, registry (PRD §6, §7, §8, §21)

| PRD requirement | Prec. | Recommended Craft design |
|---|---|---|
| §6.1 definition independent of session, inspectable without starting | `WorkflowPlugin` class attributes (`ah:workflows/plugin.py:452-476`) | `WorkflowDefinition` as validated serde data (TOML source, canonical JSON form) in `craft-workflows`; `workflow.get` returns it |
| §6.2 stable ids, explicit versions, run pins its version | Fingerprint on topology only (`ah:workflows/checkpoint.py:620-632`) | `WorkflowId` (existing name type) + `WorkflowVersion(u32)` + SHA-256 `fingerprint` of the whole canonical definition. The first run admitted against a `(id, fingerprint)` stores an immutable `workflow_definitions` row; the run keeps `(id, version, fingerprint)` and executes the stored snapshot even if the file changes or disappears |
| §6.3/§6.4 run entity and status machine; no arbitrary mutation; completion explicit | Lifecycle strings mutated by methods (`ah:runners/workflow_handle.py:40-48`, `:731-750`) | `WorkflowRunStatus` via the domain `state_machine!` macro with a matrix test (as `DelegationStatus`); `Completed` only reachable from the decider's `Complete` decision after the terminal phase's completion contract holds |
| §6.5 typed, versioned, bounded context without secrets | Typed dataclass per runner + codec switch (`ah:workflows/checkpoint.py:301-617`) | `RunContext { schema_version: u32, data: serde_json::Value }` validated against the definition's declared context schema (JSON Schema subset) on every patch; size limit in domain validation; large payloads are artifact references (`craft-artifacts`); `sensitive` parameters are stored as redacted references. Avoids `Box<dyn Any>` and per-workflow generic types (PRD §6.5 object-safety concern) |
| §6.6 phase definition: role, instructions, capability policy, limits, output schema, transitions | `PhaseSpec` (`ah:workflows/plugin.py:192-319`) | `PhaseDefinition` with kinds `Agent`, `Gate`, `Input`, `Workflow` (nested), later `FanOut`; completion contract (§9.3) and transitions are part of it |
| §6.7 attempt rows, retry never overwrites | `phase_invocation`, in-memory attempts | `phase_attempts` rows keyed `(run, phase, visit, attempt)`; counters persisted in the row |
| §6.8 checkpoint with `last_event_sequence`, checksum | `WorkflowCheckpoint` (`ah:workflows/checkpoint.py:635-710`) | Immutable `workflow_checkpoints` rows written in the same `WriteBatch` as the transition; the **run row is authoritative** (§5.3 C3) |
| §7.1 declarative format; YAML illustrative | none (Python) | TOML (matches `craft-config`) via serde; JSON accepted; no YAML dependency unless the owner insists (wave plan 7.0 already says TOML/JSON) |
| §7.2 generic runner free of per-workflow branches | `default/runner.py` (clean) but unused by built-ins | The declarative interpreter is a `WorkflowDecider` implementation; `code_plan` is shipped as declarative data to prove expressiveness |
| §7.3 custom runners with start/resume/cancel | `BaseWorkflowRunner.run/resume` | **Custom behaviour = a registered `WorkflowDecider`** (pure `decide(definition, run_view, trigger) -> Decision`), not an async loop that owns the run (§5.3 C1). `goal_flow` is the first custom decider |
| §7.4 definition owns runner construction; no switch in session manager | `build_runner` classmethod | Registry descriptor carries `decider_id`; a closed `DeciderRegistry` in `craft-runtime`/daemon composition resolves it |
| §8 registry: sources, provenance, duplicates, lazy | `ah:workflows/registry.py` | Same sources; precedence builtin < user < project **only with `override = true`**, otherwise listed as `shadowed` with a diagnostic; descriptors parsed cheaply, deciders constructed on first run |
| §21.1/21.2 validation and static graph analysis | none beyond runtime checks | Validation in `craft-workflows`: unique ids, targets exist, terminal reachable, reachability, every cycle has a `max_visits`, outcomes referenced by transitions are declared by the phase, ambiguous unconditional transitions, capability narrowing only, limits bounded by system limits |
| §21.3 versions, rollback | none | `workflow.versions` lists stored versions; "rollback" = start new runs against an older stored version; existing runs are never rewritten |
| §21.4/21.5 sandboxed validation, staged publication | `create_workflow` (`ah:workflows/create_workflow/authoring.py`) | Wave 7.5; validation uses the simulation harness (§6.9); staged files live in an artifact area invisible to the registry until published |

### Phase lifecycle, retry, errors (PRD §9, §10)

| PRD requirement | Prec. | Recommended Craft design |
|---|---|---|
| §9.1 phase entry persisted **before** provider execution | `update_phase` checkpoint before the turn (`ah:runners/workflow_handle.py:620-621`) | `advance` commits (run CAS, new attempt `Pending`, `workflow.phase.entered`, checkpoint) in one `WriteBatch`; only then is the turn requested (effect step). A sweeper starts turns for attempts left `Pending` after a crash (idempotent `turn.start` key `wf:{attempt_id}`) |
| §9.2 phase turn through the normal runtime | `run_phase_turn` -> `_run_agent_turn` | Phase turn = ordinary turn with a persisted `PhaseBinding` (role, instructions, tool/capability ceiling, budget slice, control tools) (G1); the agent loop and gateway are unchanged otherwise |
| §9.3 explicit completion evidence | CONTROL tools + events | Control tool `workflow.complete_phase{outcome, summary, output?}` validated against the phase contract, written as a durable `PhaseSignal` through a fenced gateway call (G6), idempotent per tool execution. Optional runtime evidence rules (required successful process exit, required file artifact) evaluated from durable `ToolExecution`/process records |
| §9.4 deterministic, persisted transition and reason | `_determine_transition` | `Decision.transition{to, reason, evidence_ref}` stored on the attempt and in `workflow.transition.selected`; replaying the decider on recorded inputs must give the same decision (tested) |
| §9.5 exit ordering and checkpoint | `checkpoint_phase_boundary` | One commit: attempt `Completed`, context patch, transition, event, checkpoint, next attempt `Pending` or run terminal |
| §9.6 hooks | none | MVP: none. Later: bounded, observable hooks as deciders' `on_*` callbacks that cannot widen capability; failure effect documented per hook |
| §10.1 separate provider and phase retries | Transport retry layer (`ah:runners/retry.py`) vs `PhaseAttempts` | Three layers already separated in Craft: provider attempts (agent loop), turn attempts (`max_turn_attempts`, supervisor), phase attempts (workflow). The workflow sees only **settled** turns (completed, failed non-retryable or exhausted, interrupted, awaiting approval) |
| §10.2 retry policy fields | `PhaseAttempts` limits | `RetryPolicy { max_attempts, backoff, retry_on[], max_phase_duration, max_turns, max_tool_calls, budget }`; backoff delays are durable `wake_at` on the run row, swept by the reactor (cancellable) |
| §10.3 progress-aware, hard bound | `_WORK_EVENTS`, idle vs working (`ah:workflows/phase_attempts.py:46`) | Same two budgets; evidence = durable tool/file/process records for the attempt; **plus** a hard `max_attempts_total` that is never reset by resume; user reset is an explicit audited command |
| §10.4 failure kinds | 15-kind enum | PRD enum extended with `retryable` and `resumable` flags (agenthicc's two axes) |
| §10.5 one finalization path | `finalize_failure` | `WorkflowEngine::fail_run`: records `WorkflowFailure`, last safe context, attempt, checkpoint, sets `Paused{reason}` (recoverable) or `Failed` (terminal), publishes event, in one commit |
| §10.6 exhaustion decisions, headless explicit policy | `ask_before_giving_up`, headless -> stop | Attempt `Exhausted` -> run `Paused{reason=exhausted}` with allowed actions `retry`, `skip` (if the phase allows), `cancel`; headless policy field `on_exhausted` (`pause` or `fail`) (default `pause`) |

### Permissions, human steps (PRD §11)

| PRD requirement | Prec. | Recommended Craft design |
|---|---|---|
| §11.1 capability intersection, no escalation | Mode blocked caps ∩ phase caps; `restrict_by` for children | Binding carries the **intersected** policy: `session ∩ workspace ∩ parent run ceiling ∩ phase ∩ role`; computed in the application layer with `craft-permissions` types; offered tools = profile allow-list ∩ session lists ∩ binding. (G5 withdrawn by owner decision 2026-12-02: sessions are equivalent; a child is never narrowed against its parent) |
| §11.2 vocabulary reuse | `ToolCapability` | Use Craft's permission categories and tool ids only; no workflow-specific permission model |
| §11.3 durable approval gate bound to run, phase, action | Awaited in-process request (`ah:workflows/default/runner.py:966-974`) | `Gate` phase creates a durable `ApprovalRequest` bound to `(run, attempt, action_description)` (G2); run status `WaitingForApproval`; any authorised client decides via `permission.*` or `workflow_run.approval`; reactor resumes on `permission.approved/rejected/expired`; expiry applies the gate's `on_timeout` |
| §11.4 durable user input | `ask_user` (in-process) | `Input` phase: `workflow.input.requested` event + `WaitingForInput`; `workflow_run.input` method supplies a value validated against the phase schema; deadline and default as for gates |
| §11.5 trust boundaries | Trust list for Python | Definitions are **data**; deciders are compiled-in; instruction text from project definitions is wrapped as untrusted, provenance-labelled data; project definitions can only narrow; starting a workflow from a project definition follows workspace-trust rules (owner decision Q6) |

### Nesting and agent interaction (PRD §12, §13)

| PRD requirement | Prec. | Recommended Craft design |
|---|---|---|
| §12.2 durable stack, push/suspend/return/abandon/cancel/recover | In-memory `WorkflowStack` + checkpoint chain | Frames are run rows linked by `parent_run_id` + `parent_attempt_id`; parent attempt status `WaitingForChild`; no separate frame table (the stack is a projection). Recovery walks the chain and validates links like `linked_workflow_recovery` (`ah:runners/workflow_recovery.py:313-360`) |
| §12.3 return packet, parent validates | `WorkflowReturn` bounded | `WorkflowReturn` stored on the child run (bounded summary, validated outputs against the child's declared output schema, artifact refs, metrics, failure); delivery key `return:{parent_run}:{child_run}`; the parent's decider consumes it as a trigger and writes context patches itself |
| §12.4 child inherits ceiling | `workflow_child_policy` | Child binding = parent run ceiling ∩ child declarations; parent can inspect the child's declared capability requirements via `workflow.get` before invoking |
| §12.5 depth, cycles, limits | depth 4, re-entrancy check | Static: nested invocation graph cycle check at validation. Dynamic: `max_depth` (config, default 4), ancestor-set check by workflow id, remaining budget inherited |
| §12.6 invocation modes persisted | origins `selection/user/agent` | `InvocationMode { Base, OneShot, AgentRequested, Programmatic, Scheduled{...} }` on the run; "base selection" is a session setting consumed when a turn starts (no workflow branch in `TurnService`: the client/reactor starts a run instead) |
| §13.1 discovery tools | `list_workflows`, `workflow_status`, `enter_workflow` | Same names registered in `craft-tools`; outputs bounded (rows, characters) |
| §13.2 safe-boundary invocation | Pending call applied after the turn (`ah:workflows/stack_tools.py:336`, `:46-47`) | `enter_workflow` tool returns a receipt and records an `invocation_request` row (idempotency key = tool execution id); the reactor admits it when the requesting turn **settles**; the tool-call exchange is already closed |
| §13.3 invocation approval and headless | Safe-mode approval, interactive refused in headless | Invocation policy `{auto, ask, deny}` per definition + session mode; `ask` creates an approval; headless refuses workflows that declare `interactive` gates unless a gate policy is configured |
| §13.4 status tool | `workflow_status` | Returns current run, phase, attempt, status, legal outcomes, pending gate/input, recent child returns; no credentials |

### Persistence and recovery (PRD §14)

| PRD requirement | Prec. | Recommended Craft design |
|---|---|---|
| §14.1 durable identity independent of clients | run id, checkpoint file | `WorkflowRunId` row created by `workflow_run.start` (idempotent by key); clients never own it |
| §14.2/14.3 checkpoint boundaries and contents | boundary checkpoints | Written at: run start, phase entry, signal recorded, transition, before wait, pause, recovery, terminal; contents as PRD plus `definition_fingerprint`, `session_event_sequence`, conversation `last_item_ordinal`, provider/model, workspace id, pending approval/input ids, artifact refs |
| §14.4 recovery coordinator, fail closed | `WorkflowRecoveryCoordinator` (§4 S2) | `WorkflowRecoveryService` run at daemon startup after `RuntimeSupervisor::recover_on_startup`: for each non-terminal run validate (row integrity/checksum, definition snapshot present and fingerprint matches, context decodes against its schema version, session exists and is consistent, event sequence ≥ checkpoint sequence, child chain consistent, attempts consistent with turns); failures set `Interrupted` + diagnostic, never start a replacement |
| §14.5 single owner, atomic ownership, no timestamp-only liveness | `.claim` with process identity | Three layers: session turn lease and fencing token (existing, protects every phase turn); **run row revision CAS** makes `advance` linearizable (loser re-reads and no-ops); idempotency keys on every effect. No separate run lease is needed because decisions are cheap pure functions and effects are idempotent (resolution of C4); the concurrency test in §6.9 proves it |
| §14.6 interrupted operations classification | ledger only | Delegate to `classify_incomplete` for tool/process/provider operations of the interrupted attempt; if `RequiresIntervention` the run goes `Paused{reason=needs_intervention}` and the supervisor has already marked the turn; workflows additionally mark steps `irreversible = true` in the definition so a retry of that phase demands explicit confirmation |
| §14.7 definition compatibility | refuse on fingerprint mismatch | Strategy 1 (pin exact version) by construction: the run executes its stored snapshot. Strategy 2 (migrate) only through an explicit `migrates_from` declaration; strategy 3 is the fallback |

### Replay and debugging (PRD §15)

| PRD requirement | Prec. | Recommended Craft design |
|---|---|---|
| §15.1 timeline linked to durable events | kernel events (partial) | `workflow_run.timeline` = merge of `workflow.*` events (filtered with `idx_events_type`), attempt rows, turns and child runs, each entry carrying an event `(session, sequence)` link |
| §15.2 replay modes | cassette replay (tests only) | Reuse `ReplayMode`/`ReplayManifest`; add `source_run_id`. Inspection = timeline; **deterministic simulation = re-run the decider over recorded triggers with turn outcomes taken from recorded turns** (no provider), optionally also replaying recorded provider responses through `MockedProvider` for turn-level fidelity; branch = `SessionService::fork` at the checkpoint's event sequence + new run seeded from the checkpoint context; comparative = existing divergence model with new kinds (`TransitionDiffers`, `PhaseSequenceDiffers`) |
| §15.3 replay safety | hermetic stubs | Replay never calls tools unless mode permits and each tool's `ReplayPolicy` allows; side-effecting tools require approval |
| §15.5 diagnostic export | none | Sanitised bundle: definition snapshot, run/attempt/checkpoint rows, events, recovery diagnostics; uses `craft-observability` redaction |

### Parameters, budgets, built-ins, scheduling, protocol (PRD §16 to §20)

| PRD requirement | Prec. | Recommended Craft design |
|---|---|---|
| §16 typed parameters, provenance, outputs | `WorkflowParams` dataclass | Parameter schema in the definition (types in PRD list), validated by the application service before any row is written; provenance enum on each value; outputs validated against declared output schema before `Completed` |
| §16.4 explicit publication of artifacts | `PublishedArtifact` receipts | Child artifacts are `ArtifactRef`s owned by the child session; the parent receives references; publishing into a workspace is a separate, permissioned phase action |
| §17 budgets, child inherits remaining | none | `RunBudget` (duration, phases, attempts, turns, tool calls, tokens, cost) clamped by `Budgets::clamp_to` and system limits; consumption derived from turn usage; checked at every `advance`; per-turn slice passed in the binding so the agent loop's existing budget guards enforce inside a turn; children get `remaining` not a fresh budget |
| §18 built-ins | 12 built-ins, custom runners | `code_plan` as declarative TOML; `parallel_code_plan` as declarative with a `FanOut` phase over delegations; `goal_flow` as the first custom decider; `create_workflow` staged authoring |
| §19 scheduling separate, occurrence identity | schedules subsystem (S12) | Only `workflow_run.start{idempotency_key, invocation_mode = Scheduled}`; unique index on the key; admission records definition version; cron/recurrence is a later subsystem (wave plan §2) |
| §20.1 to §20.4 protocol | none | Method names from wave plan 7.1: `workflow.list/get/versions`, `workflow_run.start/get/list/phases/attempts/timeline/checkpoints/children/pause/resume/cancel/retry/skip/input/approval`; only actions legal for the run's state and the phase's declared policy are accepted (typed `invalid_state` errors) |
| §20.5 streaming | kernel projection | `workflow.*` events are normal durable session events; clients use `session.subscribe` with their cursor; nested run events live in the run's session |
| §20.6 TUI | TUI owns the run (agenthicc) | Presentation only through the SDK (§6.8) |

### Observability, testing, performance (PRD §23 to §25)

| PRD requirement | Prec. | Recommended Craft design |
|---|---|---|
| §23 test strategy | per-built-in resume test, cassettes | Deterministic simulation harness + crash-at-every-commit matrix (§6.9) over in-memory ports, then the real daemon wiring for scenarios A to F |
| §24 performance | none | Status queries read run rows and the latest attempt only; `active` partial indexes; checkpoint size limit; no checkpoint per token; benchmark startup and recovery after measuring |
| §25 observability ids | none | Events carry `run_id`, `attempt_id`, `transition_id`, `checkpoint_id` in payloads; `correlation_id` of workflow commands = run id; spans `workflow.run` > `workflow.phase` > `workflow.attempt` > existing `agent.turn`; metrics per PRD list through `craft-observability` |

## 5.3 Conflicts between PRD 05 and Craft's architecture principles, with resolutions

| # | PRD text | Conflicting rule | Resolution |
|---|---|---|---|
| C1 | §5.2 "Workflow Run Handle owns one active run's lifecycle"; §7.3 `async fn start/resume(&mut self, ctx)` runner that owns execution | `CLAUDE.md` §6.3 "Never equate a Tokio task with a durable session"; §8.1 structured ownership; PRD §3.5 itself | **Decider/reactor model**: a run has no owning task. A pure `WorkflowDecider` answers "given this durable state and this trigger, what next?"; a supervised reactor commits decisions and performs idempotent effects. PRD §7.3's three methods become `Start`, `Resume` and `Cancel` **triggers**. `WorkflowRunner` remains the user-facing term for "definition + decider" |
| C2 | §22.1 workflow subsystem may depend on event, storage, worker interfaces | ADR 0007 §7.2: `craft-workflows` depends on `craft-domain` only; leaf adapters must not depend on `craft-application`/`runtime`/`storage` (§7.3) | Keep `craft-workflows` a **pure leaf**: definition model, TOML/JSON parsing, validation, graph analysis, fingerprinting, the declarative interpreter and context-patch validation. Put ports and `WorkflowService` in `craft-application`, storage in `craft-storage`, the reactor and recovery in `craft-runtime` (already allowed to depend on `workflows`), composition in `craft-daemon`. No ADR amendment needed |
| C3 | §6.8/§14: checkpoint is the restoration authority | `docs/architecture/event-architecture.md` §7 "checkpoint ... never replaces events"; AGENTS §2.3 state and events atomic | Run/attempt rows are the authority (updated by CAS with events); checkpoints are immutable snapshots in the same commit used for branch, replay and integrity checks |
| C4 | §14.5 "run must have one active execution owner ... lease" | Leases bind `(session, runtime, generation, worker)` and exist only while a turn executes (`docs/architecture/runtime-supervision.md` §4-§5) | Ownership = session turn lease + run-row CAS + idempotent effects (see §5.2 §14.5). If the owner wants an explicit run claim for audit, add `owner_instance` as informational only |
| C5 | §12.1/§24 parallel child workflows | One active turn per session (`docs/architecture/runtime-supervision.md` §4) | Sequential nested workflows share the session; **parallel** branches are child sessions via delegations (each may host its own run). Document that fan-out branches do not share the parent conversation |
| C6 | §20 REST-style paths | ADR 0005 JSON-RPC methods; wave plan 7.1 already lists method names | Use the method names; add an HTTP mapping note only if the server exposes one |
| C7 | §12.2 `WorkflowFrameId`, `WorkflowInvocationId` as separate ids | Avoid speculative abstractions (CLAUDE.md §7.3) | Frame = child run id; invocation = idempotency key of the invocation request. Keep them as projections in DTOs |
| C8 | §7.3/§22.4 custom workflows stored as dynamic trait objects | §2.3 "no arbitrary Rust execution through definitions" | Deciders are compiled-in and registered by id; user/project definitions can select a decider but not supply one. Third-party deciders need a future plugin boundary (out of scope) |
| C9 | §6.4 status list includes both `Interrupted` and `Abandoned`, no explicit waiting-for-child | `docs/architecture/orchestration.md` §2.1 proposes `WaitingForChildren` | Add `WaitingForChild` (run status) for suspended parents; `Abandoned` = child abandoned by its parent decision; `Interrupted` = infrastructure interruption awaiting recovery (resumable) |
| C10 | §13.2 "validated after the current agent turn reaches a safe boundary" | Tool call exchange must be closed (`docs/architecture/agent-runtime.md` §5-§6) | Satisfied: the tool returns normally; admission happens on settlement; the agent is told "your turn ends now" like agenthicc (`ah:workflows/stack_tools.py:108-113`) |
| C11 | §10.2/§17 workflow budgets | Budget accounting is per session/turn today | Run budget is derived from turn usage by the engine; no new accounting source |
| C12 | Wave plan "no workflow-specific branches in session/turn services" | `TurnService` is where a "base workflow" selection would naturally hook | Base selection is a client-visible session attribute plus a reactor rule (when a user turn arrives for a session with a base workflow and no active run, the client or reactor calls `workflow_run.start`); `TurnService` stays workflow-agnostic |

## 5.4 Gaps in existing Craft primitives that Wave 7 must close

| # | Gap (Source) | Proposed minimal change | Owner crate |
|---|---|---|---|
| G1 | A turn's profile, tool permissions and budgets come only from `SessionConfig` (`crates/craft-runtime/src/agent/turn.rs:108`, `:358`); `StartTurn` carries only text (`crates/craft-application/src/services/turn.rs:66-75`) | Add an optional, persisted `TurnBinding` (workflow run, attempt, phase id, instructions, role, tool-policy narrowing, budget slice) to the turn record and surface it through `ConversationSource`; the loop applies it as an additional intersection | domain, application, runtime |
| G2 | `ApprovalRequest` requires `turn_id` and `runtime_id` (`crates/craft-domain/src/entities/approval.rs:163-199`); a gate between turns has neither | Make them optional behind a subject enum (`ToolExecution` / `WorkflowGate{run, attempt}`); keep `permission.*` events and ADR 0014's single record | domain, application, storage, permissions sink |
| G3 | Outbox has one `delivered_at` (single consumer, `crates/craft-storage/migrations/0001_initial.sql:236-247`), so a second consumer such as a workflow reactor cannot track its own progress | **Optional** under the level-triggered design (§6.1): the reactor reconciles from rows and uses wake hints plus a periodic sweep. If the owner wants event-driven wake-ups without polling, add named consumers (`outbox_consumers(consumer, last_outbox_id)`, purge respects the slowest) or per-projection cursors over the event store (`docs/architecture/event-architecture.md` §10) | application, storage |
| G4 | `WriteOp` is a closed set with no run, attempt, checkpoint or delegation op (`crates/craft-application/src/ports/uow.rs:50-100`; orchestration needed a two-commit order to cope, `crates/craft-application/src/services/orchestration.rs:20-39`) | Add `WriteOp::WorkflowRun`, `PhaseAttempt`, `WorkflowCheckpoint` with `Precondition::Revision`; contract suite and in-memory backend updated | application, storage |
| G5 | `SessionConfig::overlay_on` **replaces** `tool_permissions` when the overlay is non-default and does not intersect with the parent (`crates/craft-domain/src/entities/session.rs:196-212`), while `docs/architecture/orchestration.md` §4 promises "attenuation only". `spawn_child` uses it (`crates/craft-application/src/services/orchestration.rs:235`). I did not find a test that exercises a child allow-list wider than the parent's. Treat as a **security finding** to verify before workflows build on delegations | `ToolPermissions::attenuate(parent)` (allow = intersection, deny = union) used by `overlay_on`/`spawn_child`; regression test | domain |
| G6 | A tool running in the execution plane cannot write a workflow record: `WorkerGateway` has `publish_events`, `put_*`, `finish_turn`, `request_approval`, `save_checkpoint` only (`docs/architecture/runtime-supervision.md` §5) | Add a fenced `record_phase_signal(token, signal)` to `WorkerGateway` (+ `StoreGateway`, memory backend, fakes) that appends the signal row and `workflow.phase.signal.recorded` in one batch | application, runtime |
| G7 | No way to start a turn from an event (`docs/tui/claude-code-parity.md:277` notes the same for process exits) | The reactor calls `TurnService::start` as a system principal with the attempt's idempotency key | application |
| G8 | No durable timers: backoff and gate deadlines need a wake-up that survives restarts | `wake_at` column on `workflow_runs` plus a reactor sweep; no generic timer service | storage, runtime |
| G9 | Protocol/DTO stubs are thin: `WorkflowInfo{name, description, scope, step_count}` (`crates/craft-protocol/src/dto/catalog.rs:89-100`) and `workflow.list` is `NotYet` (`crates/craft-server/src/status.rs:120`) | Extend additively with optional fields (version, fingerprint, source, parameters, requirements); add methods; catalog-identity and golden tests | protocol, server |

# 6. Recommended Wave 7 implementation plan

This section is a **proposal for the `workflow-engine` ADR (step 7.0)**. It changes no code.
Everything marked "gap" is listed in §5.4.

## 6.1 Execution model: durable decider plus level-triggered reactor

**A workflow run is a row, not a task.** Orchestration is a pure function; execution stays in the
existing runtime.

```text
decide(definition_snapshot, run_view, trigger) -> Decision
  trigger  = Start | PhaseSignal(outcome, output) | TurnSettled(status) | GateResolved(decision)
           | InputProvided(value) | ChildReturned(packet) | WakeAt | UserCommand(cmd) | Resume
  Decision = { context_patch, transition?, next: EnterPhase | Wait(Approval|Input|Child|Timer)
                                              | RetryPhase(reason) | Pause(reason) | Complete(outputs)
                                              | Fail(kind, retryable, resumable), reason }
```

* **Pure and deterministic.** No clock, no I/O, no randomness: `now` and ids are inputs. Replaying the
  same recorded triggers must produce the same decisions (this is what makes deterministic simulation and
  regression of definitions possible; PRD §9.4 and §15.2).
* **Declarative interpreter first.** The interpreter of the definition graph is one decider. A custom
  decider (`goal_flow`) is another implementation of the same trait, registered by id. Neither performs
  agent work; agent work is always a phase turn.
* **Engine commit.** `WorkflowEngine::advance(run_id, trigger)` loads the run (revision r), calls the
  decider, validates the decision (legal status change, legal transition target, budget, limits, context
  schema) and commits **one `WriteBatch`**: run row at `Revision(r)`, attempt rows, checkpoint row, events.
  A lost CAS means another advancer won; the loser re-reads and recomputes (usually a no-op).
* **Effects after commit, derived from state.** Effects are never queued in memory. They are re-derived
  from rows: an attempt in `Pending` with no turn means "start the turn"; an attempt `Waiting(gate)` with a
  resolved approval means "advance on GateResolved"; a run with `wake_at <= now` means "advance on WakeAt";
  a parent in `WaitingForChild` whose child is terminal means "advance on ChildReturned".
* **Reactor.** One supervised task in `craft-runtime` (cancellation token, bounded wake channel, owned by
  the daemon task registry, shutdown within the deadline). It reconciles runs when woken (after commits,
  turn settlement, approval decisions, delegation completion, timers, user commands) and on a periodic sweep,
  and once at daemon startup after `RuntimeSupervisor::recover_on_startup`. Wake-ups are an optimisation;
  correctness comes from the sweep reading the store (same principle as the event hub,
  `docs/architecture/event-architecture.md` §4).
* **Idempotent effects.** `turn.start` uses key `wf:{attempt_id}`; approvals and delegations use
  `wf:{attempt_id}:gate` / `:child:{n}`; control-tool signals are idempotent per tool execution id; child
  returns use `return:{parent_run}:{child_run}`. A crash between any commit and its effect only delays the
  effect.

```mermaid
sequenceDiagram
    participant C as Client (any)
    participant S as WorkflowService
    participant E as WorkflowEngine
    participant DB as Store (WriteBatch)
    participant R as Reactor
    participant T as TurnService + Supervisor
    participant A as Agent loop (worker)

    C->>S: workflow_run.start(def, params, idempotency_key)
    S->>E: advance(Start)
    E->>DB: K1 commit: run Running, attempt#1 Pending, events, checkpoint
    R->>DB: reconcile: attempt Pending, no turn
    R->>T: E1 turn.start(key wf:attempt, TurnBinding)
    T->>A: assign turn (fencing token, binding)
    A->>A: model + tools (existing loop)
    A->>DB: tool workflow.complete_phase -> record_phase_signal (fenced)
    A-->>T: TurnEnd::Completed
    T->>DB: finish_turn (existing)
    R->>DB: reconcile: turn settled, signal present
    R->>E: advance(PhaseSignal)
    E->>DB: K2 commit: attempt Completed, context patch, transition, next attempt Pending, checkpoint, events
    Note over C,DB: Clients only see durable events (session.subscribe) and rows
```

Crash analysis of the design (full matrix in §6.9):

| Crash after | Persisted | Recovery action |
|---|---|---|
| K1, before E1 | attempt `Pending`, no turn | Sweep starts the turn (idempotent key) |
| E1 accepted, before the attempt learns the turn id | Turn exists with key `wf:{attempt}` | Sweep looks up the turn by key and links it |
| Turn running, daemon dies | Supervisor recovery (existing, fencing + generation) | Turn resumes or is marked interrupted; run follows via reconcile |
| Signal recorded, turn not yet settled | `PhaseSignal` row | Signal is evidence only after the turn settles; reconcile waits for settlement |
| Turn settled, before K2 | Signal + settled turn | Reconcile calls `advance(PhaseSignal)` |
| K2, before next effect | Next attempt `Pending` | As K1 |
| Approval decided while no daemon | Approval row `Approved` | Startup reconcile advances the gate |

## 6.2 Crates and modules

| Crate | Additions | Notes |
|---|---|---|
| `craft-domain` | `entities/workflow.rs` (`WorkflowRun`, `PhaseAttempt`, `WorkflowCheckpoint`, `WorkflowFailure`, `WorkflowReturn`, `RunContext`, `RunBudget`, `PhaseSignal`, `TurnBinding`), `state/workflow.rs` (`WorkflowRunStatus`, `PhaseAttemptStatus` via `state_machine!`), ids `WorkflowRunId` (`wfr_`), `PhaseAttemptId` (`pha_`), `WorkflowCheckpointId` (`wfc_`), names `PhaseId`, `OutcomeName`, `WorkflowVersion`; `ToolPermissions::attenuate`; events (see §6.6) in `events/catalog.rs` | Pure; no tokio. Event catalog and protocol catalog must stay identical (existing test) |
| `craft-workflows` (new, leaf, depends on `craft-domain` only) | `definition/{model, parse, validate, graph, fingerprint}`, `decider/{mod, declarative, patch}` (trait + interpreter + context-patch validation), `registry/{descriptor, provenance, precedence}`, `builtins/` (TOML sources via `include_str!`) | No I/O, no async: file loading is done by the daemon adapter and handed in as strings |
| `craft-application` | ports `WorkflowRunRepo`, `PhaseAttemptRepo`, `WorkflowCheckpointStore`, `WorkflowDefinitionStore` (+ `memory` impls and contract suite, per wave plan 7.1); `services/workflow/{service, engine, binding, reconcile, recovery, timeline}.rs`; `WriteOp` additions (G4); `WorkerGateway::record_phase_signal` (G6) | `WorkflowService` = authz + commands + queries; `WorkflowEngine` = `advance`; `reconcile` = pure derivation of "what is pending" from rows |
| `craft-runtime` | `workflow/reactor.rs` (supervised task), `workflow/decider_registry.rs`, startup hook after `recover_on_startup`; agent loop reads `TurnBinding` (G1) | May depend on `craft-workflows` (ADR 0007 §7.2) |
| `craft-tools` | `builtin/workflow.rs`: `list_workflows`, `get_workflow`, `workflow_status`, `enter_workflow`, `workflow.complete_phase`; port trait `WorkflowToolPort` | Implemented in `craft-daemon::adapters` over gateway/services, like `ApprovalSink` (ADR 0014) |
| `craft-storage` | migration `0002_workflows.sql`; repo impls; run/attempt/checkpoint/definition tables; outbox consumers if G3 is taken | Forward-only, additive (CLAUDE.md §11) |
| `craft-protocol` | methods, DTOs, event payloads, capability `workflows`; golden fixtures | Additive; `WorkflowInfo` gains optional fields |
| `craft-server` | handlers mapping methods to `WorkflowService`; status table entries replace `NotYet` | |
| `craft-daemon` | composition: deciders, definition loader (reads user/project dirs through the executor/config), reactor task, adapters | |
| `craft-client`, `craft-cli`, `craft-tui` | SDK methods; `craft workflow ...`; TUI status, commands, panel | Protocol only |

Dependency check at each merge: `cargo metadata` against ADR 0007 §7.2; `craft-workflows` must not name
`craft-application`, `craft-runtime` or `craft-storage`.

## 6.3 Domain model

### Definition (immutable data)

| Type | Key fields |
|---|---|
| `WorkflowDefinition` | `id: WorkflowId`, `version: WorkflowVersion`, `fingerprint`, `name`, `description`, `parameters: Vec<ParameterSpec>`, `outputs: Vec<OutputSpec>`, `context_schema_version`, `context_schema?`, `phases: Vec<PhaseDefinition>`, `start: PhaseId`, `limits: RunLimits`, `invocation: InvocationPolicy`, `decider: DeciderRef` (`declarative` or registered id + version), `metadata` |
| `PhaseDefinition` | `id`, `name`, `kind: Agent{role: AgentId, instructions, capability_policy, tool_allow}` / `Gate{summary_template, approvers, deadline, on_timeout, on_reject}` / `Input{prompt, schema, deadline, default}` / `Workflow{workflow_id, params_map, output_map}` (P2) / `FanOut{...}` (P3); `completion: Signal{outcomes}` or `StructuredOutput{schema}` or `Decision`; `evidence: Vec<EvidenceRule>` (optional runtime checks); `limits: PhaseLimits{max_turns, max_attempts, idle_attempts, working_attempts, max_duration, budget_slice}`; `retry: RetryPolicy`; `irreversible: bool`; `transitions: Vec<Transition{when: Outcome(name) or Always or Predicate(expr), to, max_visits?}>`; `terminal: bool` |
| `ParameterSpec` | `name`, `type` (string, bool, int, number, enum, array, object, file/workspace/artifact ref), `required`, `default`, `constraints`, `sensitive` |
| `InvocationPolicy` | `agent_callable`, `interactive`, `allows_children`, `reentrant`, `approval: auto, ask or deny`, `when_to_use`, `returns` (agenthicc's `WorkflowInvocation`, `ah:workflows/plugin.py:129-140`) |
| `WorkflowSource` | `BuiltIn`, `UserGlobal`, `ProjectLocal`, `InstalledPackage`, `ExternalProvider` (PRD §8.3) plus `path` and `shadowed_by` |

### Runtime state (rows)

| Type | Key fields | Notes |
|---|---|---|
| `WorkflowRun` | `id`, `session_id`, `definition_ref{id, version, fingerprint}`, `parent_run_id?`, `parent_attempt_id?`, `invocation_mode`, `idempotency_key?`, `status`, `pause_reason?`, `current_phase?`, `visit_counts: map<PhaseId,u32>`, `context: RunContext`, `params` (+ provenance), `budget{limits, consumed}`, `wake_at?`, `failure?`, `return?`, `last_event_sequence`, `revision`, timestamps | CAS target of every transition |
| `PhaseAttempt` | `id`, `run_id`, `phase_id`, `visit`, `attempt`, `status`, `turn_id?`, `delegation_id?`, `approval_id?`, `input_request?`, `signal?`, `outcome?`, `counters{idle, working, tool_calls, files_changed, turns}`, `failure?`, `started_at`, `ended_at?`, `revision` | Never overwritten by a retry; unique `(run, phase, visit, attempt)` |
| `PhaseSignal` | `attempt_id`, `tool_execution_id`, `outcome`, `summary`, `output?`, `recorded_at` | Written through the fenced gateway; idempotent per tool execution |
| `WorkflowCheckpoint` | `id`, `run_id`, `run_revision`, `kind`, `last_event_sequence`, `context`, `phase`, `attempt`, `visit_counts`, `status`, `checksum` | Immutable snapshots; boundary kinds as §5.2 |
| `WorkflowFailure` | `kind: WorkflowFailureKind`, `retryable`, `resumable`, `message` (redacted, bounded), `phase`, `attempt`, `refs` (turn, tool execution, provider invocation, checkpoint) | |
| `WorkflowReturn` | bounded summary, validated outputs, artifact refs, metrics, failure | stored on the child run |
| `TurnBinding` | `run_id`, `attempt_id`, `phase_id`, `role`, `instructions` (rendered, capped), `tool_ceiling`, `budget_slice`, `control_tools`, `origin` label | persisted with the turn (G1) |

### Run status machine (illustrative; matrix test required)

```mermaid
stateDiagram-v2
    [*] --> Created
    Created --> Queued: session busy
    Created --> Running
    Queued --> Running
    Running --> WaitingForApproval: gate
    Running --> WaitingForInput: input phase
    Running --> WaitingForChild: nested / fan-out
    WaitingForApproval --> Running: approved / policy
    WaitingForInput --> Running
    WaitingForChild --> Running: child returned
    Running --> Paused: user pause, exhausted, needs intervention
    Paused --> Resuming
    Running --> Interrupted: worker/daemon loss, failed recovery check
    WaitingForApproval --> Interrupted
    Interrupted --> Resuming
    Resuming --> Running
    Resuming --> Interrupted: validation failed
    Running --> Completed: terminal phase contract met
    Running --> Failed: non-resumable failure, unrecoverable policy
    Created --> Cancelled
    Running --> Cancelled
    Paused --> Cancelled
    WaitingForChild --> Abandoned: parent decision or archive
    Completed --> [*]
    Failed --> [*]
    Cancelled --> [*]
    Abandoned --> [*]
```

Attempt status: `Pending -> Running -> {Waiting -> Running} -> Completed | Failed | Exhausted | Cancelled`;
`Exhausted` is the only status that makes the run `Paused{reason=exhausted}`.

### Definition example (declarative, TOML, illustrative)

```toml
id = "code_plan"
version = 1
name = "Plan, implement, review"

[[parameters]]
name = "task"
type = "string"
required = true

[[phases]]
id = "plan"
kind = "agent"
role = "planner"
instructions = "Explore the repository, then write an implementation plan."
completion = { signal = ["plan_ready"] }
limits = { max_turns = 20, idle_attempts = 5, working_attempts = 15 }
transitions = [{ when = "plan_ready", to = "approve_plan" }]

[[phases]]
id = "approve_plan"
kind = "gate"
summary = "Approve the plan before any file is changed"
on_timeout = "pause"
transitions = [{ when = "approved", to = "implement" }, { when = "rejected", to = "plan", max_visits = 5 }]

[[phases]]
id = "implement"
kind = "agent"
role = "implementer"
capability = { write = true, shell = true }
completion = { signal = ["implemented"] }
evidence = [{ require = "no_failed_commands" }]
transitions = [{ when = "implemented", to = "review" }]

[[phases]]
id = "review"
kind = "agent"
role = "reviewer"
capability = { write = false }
completion = { signal = ["review_passed", "review_failed"] }
transitions = [{ when = "review_passed", to = "done" }, { when = "review_failed", to = "implement", max_visits = 5 }]

[[phases]]
id = "done"
terminal = true
```

## 6.4 Registry, trust and provenance

* Sources scanned by the daemon adapter: built-ins (embedded), user-global (`craft-config` user directory),
  project-local (`.craft/workflows/*.toml`). The adapter reads text; `craft-workflows` parses and validates.
* Listing parses headers cheaply; deciders are constructed on first run.
* Precedence project > user > built-in applies **only** when the file sets `override = true`; otherwise
  both are listed with `shadowed_by`/`shadows` diagnostics and the higher-trust definition stays active.
* Admission records `(id, version, fingerprint)` and stores the snapshot in `workflow_definitions`.
* `DeciderRef` must name a registered decider; unknown ids fail validation. No code is loaded from
  definition files.
* Project definitions may only narrow capabilities (validated against the ceiling at admission and again per
  phase), and their instruction text is injected as provenance-labelled untrusted data.

## 6.5 Storage and migration notes (`0002_workflows.sql`, additive)

Conventions follow ADR 0012: 16-byte blob ids, nanosecond integer timestamps, `revision`, JSON `doc`
plus projection columns only where SQL must see them.

| Table | Projection columns | Indexes / constraints |
|---|---|---|
| `workflow_definitions` | `workflow_id TEXT`, `version INT`, `fingerprint TEXT`, `source TEXT`, `created_at` | `PRIMARY KEY (workflow_id, version)`, `UNIQUE (fingerprint)`; `doc` = canonical JSON (bounded) |
| `workflow_runs` | `id`, `session_id`, `parent_run_id?`, `workflow_id`, `version`, `fingerprint`, `status`, `active INT`, `idempotency_key?`, `wake_at?`, `created_at`, `updated_at`, `revision` | `UNIQUE (idempotency_key) WHERE NOT NULL`; `(session_id, created_at)`; partial `(status) WHERE active=1`; `(parent_run_id)`; `(wake_at) WHERE wake_at IS NOT NULL AND active=1` |
| `phase_attempts` | `id`, `run_id`, `phase_id`, `visit`, `attempt`, `status`, `turn_id?`, `approval_id?`, `created_at`, `revision` | `UNIQUE (run_id, phase_id, visit, attempt)`; `(run_id, created_at)`; `(turn_id) WHERE NOT NULL`; `(status) WHERE status IN ('pending','waiting')` for sweeps |
| `workflow_checkpoints` | `id`, `run_id`, `run_revision`, `kind`, `last_event_sequence`, `checksum`, `created_at` | `(run_id, run_revision)` unique; immutable (triggers reject UPDATE/DELETE as for `redactions`) |
| `outbox_consumers` (only if G3 taken) | `consumer TEXT PK`, `last_outbox_id INT` | purge uses `min(last_outbox_id)` |

Migration notes:

1. The existing placeholder `workflows(id, name, created_at, revision, doc)` table
   (`crates/craft-storage/migrations/0001_initial.sql:597-600`) is empty and unused in Rust
   (`grep` finds no reference in `crates/craft-storage/src`). Do **not** drop it (CLAUDE.md §11); leave it
   and document it as reserved/deprecated, or reuse it only after a documented empty-table check.
2. `0002` runs in its own transaction; the adapter already writes `<db>.pre-migration-v<N>.bak` before applying
   (`docs/architecture/persistence.md` "Migrations").
3. Migration tests: fresh database; upgrade from the frozen version-1 schema **with rows**; checksum tampering;
   interrupted migration; newer database refused (existing harness in `crates/craft-storage/tests/migrations.rs`).
4. Run/attempt `doc` bound: `max_document_bytes` (default 4 MiB, ADR 0012 §3); context larger than the
   configured run-context limit (proposal: 256 KiB) is rejected, content belongs in artifacts.
5. Timeline queries use `idx_events_type (session_id, event_type, sequence)` with a `run_id` payload filter at MVP
   scale; add an indexed `workflow_run_id` event column only if the baseline shows a need (later migration).

## 6.6 Events and protocol

### Events (added to the domain **and** protocol catalogs; all durable, in the run's session log)

| Event | Payload essentials |
|---|---|
| `workflow.run.created` / `.started` | run id, definition ref, invocation mode, parent run, params digest (sensitive redacted) |
| `workflow.run.status_changed` | run id, from, to, reason, revision |
| `workflow.run.completed` / `.failed` / `.cancelled` | outputs digest or failure, metrics summary |
| `workflow.phase.entered` | run, phase, visit, attempt id, role, binding digest |
| `workflow.phase.signal.recorded` | attempt id, outcome, summary, tool execution id |
| `workflow.phase.completed` / `.attempt.failed` / `.attempt.exhausted` | attempt id, counters, reason |
| `workflow.transition.selected` | transition id, from, to, outcome, reason, evidence refs |
| `workflow.gate.requested` / `.resolved` | approval id, attempt id, decision, decider |
| `workflow.input.requested` / `.provided` | attempt id, schema digest |
| `workflow.child.invoked` / `.returned` | child run id, return key, status |
| `workflow.checkpoint.created` | checkpoint id, kind, run revision, last event sequence |
| `workflow.recovery.started` / `.completed` / `.refused` | run id, checks failed, action |

### Methods (names fixed by wave plan 7.1; params and results sketched)

| Method | Idempotency / auth | Notes |
|---|---|---|
| `workflow.list`, `workflow.get`, `workflow.versions` | read-only | Filters, pagination, provenance, parameter schema, capability requirements |
| `workflow_run.start` | idempotent by `idempotency_key` (also the schedule occurrence key) | Validates definition, params, authorization, ceiling, limits, invocation policy |
| `workflow_run.get`, `.list`, `.phases`, `.attempts`, `.timeline`, `.checkpoints`, `.children` | read-only | Paginated; status queries never load full history |
| `workflow_run.pause`, `.resume`, `.cancel` | idempotent by target state | `resume` re-validates (recovery rules) |
| `workflow_run.retry`, `.skip` | only where the phase policy allows | Audited; retry reset of budgets is explicit |
| `workflow_run.input`, `.approval` | idempotent by request id | `approval` delegates to the single approval record (ADR 0014) |

New authorization operations (read run, control run, approve gate) extend `craft_domain::authz::Operation`
with the same role mapping as sessions. Errors are typed (`invalid_state`, `definition_not_found`,
`parameter_invalid`, `ceiling_exceeded`, `limit_exceeded`). Capability flag `workflows`; clients without it
simply never see run events as meaningful and the methods return `unsupported`.

## 6.7 Phase control tools and completion

* `workflow.complete_phase{outcome, summary, output?}`: offered only in phases whose completion contract is
  `Signal`/`StructuredOutput`; validates `outcome` against the declared set and `output` against the schema;
  calls `WorkerGateway::record_phase_signal` (G6). The tool result tells the model the phase ends now.
* The phase prompt block (like agenthicc's "PHASE TRANSITION TOOLS", `ah:workflows/plugin.py:98-113`) lists the
  exact outcomes. It is a `ContextContributor` snippet: size-capped, labelled workflow-authored, "cannot grant
  permissions".
* **Evidence of progress** for retry accounting: count of durable `ToolExecution`s (completed, side-effect
  class not read-only) and process records created during the attempt; explicit `EvidenceRule`s (for example
  "all commands exited zero") are evaluated from those records, not from model text.
* **Missing signal:** the turn settled `Completed` without a signal -> reminder retry through the same session
  (next attempt, new turn, input item `origin=workflow`) using agenthicc's idle/working reminder texts;
  budgets as §5.2 (§10.3).
* Mid-turn questions to the user keep using the existing user-input path; they do not need a workflow state.

## 6.8 Client surfaces (presentation only)

| Surface | Content |
|---|---|
| Status line | `wf <name> · <phase> i/N · attempt a/b · <status>`; waiting states highlighted; data from `workflow_run.get` + events |
| Slash commands / palette | `/workflow` with subcommands list, start, status, pause, resume, cancel, retry, skip, timeline, children; `/approve` and `/answer` reuse the existing approval and input prompts when a gate or input is pending |
| Panel / screen | Phase list with visit and attempt counters, current gate/input, child runs, last transition and reason; "open timeline" |
| Notifications | `WaitingForApproval` / `WaitingForInput` / `Interrupted` raise an attention marker for every attached client |
| CLI | `craft workflow` with subcommands list, show, start, status, pause, resume, cancel, retry, skip, input, approve, timeline, export, `--json`, `--wait` using the SDK |
| Second client | Attaches by session id, reads run rows, resumes events from its own cursor; owns nothing |

The TUI keeps no workflow state machine: its reducer applies `workflow.*` events and refetches rows after a
gap, like any other event (PRD 06 headless and event-sequence tests, `prds/02-wave-plan.md` §4).

## 6.9 Test strategy

### Layers

1. **Pure unit and property tests (`craft-workflows`, `craft-domain`).** Definition validation (valid, duplicate
   ids, missing targets, missing terminal, unreachable, unbounded cycles, ambiguous transitions, parameter
   errors); fingerprint stability (golden hashes; any semantic change alters it); state-machine matrices and
   random walks (pattern of `crates/craft-domain/src/state/delegation.rs`); **decider determinism** (same inputs
   give the same `Decision`, proptest over generated graphs and trigger sequences); context-patch schema and size
   limits; **capability intersection never widens** (result is a subset of every input, proptest).
2. **Deterministic simulation harness** in `craft-application` test support, next to `services/testing.rs`:
   manual clock, deterministic ids, in-memory ports, a scripted `TurnRunner` (as in
   `crates/craft-runtime/tests/support_supervisor/`) whose per-attempt behaviour is declared in a scenario:
   `complete(signal)`, `complete(no_signal)`, `fail(retryable|fatal)`, `await_approval`, `needs_intervention`,
   `panic`, `tool(side_effect_counter)`. No provider and no credentials; `MockedProvider` is added for
   turn-level fidelity tests.
3. **Crash-at-every-boundary matrix.** Wrap `UnitOfWork` and the effect executor in a fault injector that can
   (a) abort before the k-th commit, (b) abort after the k-th commit before its effect, (c) drop the effect. For
   each scenario run once without faults to count N commits/effects, then for every `k in 0..N` and each fault
   mode rebuild **every in-memory object from the store** (engine, reactor, supervisor, services = "process
   restart"), run recovery and drive to quiescence. Assertions per run:
   * the final run status and outputs equal the fault-free run (or an explicitly allowed
     `Paused/Interrupted` with the correct reason when the fault legitimately needs a human);
   * at most one non-terminal attempt per run; attempt numbers and `visit_counts` never decrease;
   * at most one turn per attempt (by key); completed phases are not re-run;
   * budgets and idle/working counters never decrease across recovery (agenthicc's weakness W11);
   * event sequence gapless; exactly one `workflow.transition.selected` per completed attempt;
   * the scripted side-effecting tool executed at most once per attempt;
   * run row revision equals the revision in the latest checkpoint after quiescence.
   Seeds are logged; failing seeds replay. This replaces agenthicc's "stop after the first boundary"
   (§4.2 W20).
4. **Concurrency tests.** Two reactors (or two `advance` calls via two `WorkflowService` handles) racing on the
   same run with a barrier, repeated under `tokio` multi-thread; two clients resuming/approving/cancelling
   simultaneously; stale reactor after a lost CAS. Property: result equals one sequential order; no duplicate
   turn. Also a "two supervisors on one store" variant mirroring `crates/craft-runtime/tests/supervisor_control.rs`.
5. **Recovery tests.** Daemon restart with runs in every status; corrupted checkpoint checksum; missing
   definition snapshot; fingerprint mismatch; context schema version unknown; event sequence behind checkpoint;
   broken parent/child chain; worker lost mid-attempt classified through `classify_incomplete`; approval decided
   while down; startup pass idempotent (second run changes nothing), as for `recover_on_startup`.
6. **Security tests (CLAUDE.md §12).** No capability escalation by phase, child run or project definition;
   unregistered `decider` rejected; headless gate never auto-approves; instruction text cannot alter the tool
   list; path traversal and oversize in definition files; sensitive parameters never in events, checkpoints,
   exports or logs; signal from a stale fencing token rejected; signal for another run's attempt rejected;
   `G5` regression (child allow-list wider than the parent's is clamped); malicious outcome names and
   context patches (injection into schema, size bombs); depth/cycle/recursion limits.
7. **Protocol tests.** Golden JSON for every DTO and event payload; compatibility with unknown event kinds
   (`EventKind::Unknown`); independent protocol test using the SDK and raw JSON-RPC; reconnect mid-run and
   replay from a cursor; cursor invalid/expired behaviour; catalog-identity test stays green.
8. **Scenarios A to F of PRD §23.10** against the real daemon wiring with `MockedProvider` (the daemon end-to-end
   suite described in `docs/architecture/daemon.md` §4): A success; B provider failure then restart then resume;
   C nested workflows (P2); D permission narrowing; E concurrent resume from two clients; F deterministic replay
   with providers disabled.
9. **Replay/regression of definitions.** A recorded run is re-decided with a changed definition: divergences are
   reported with the existing `Divergence` model (new kinds `TransitionDiffers`, `PhaseSequenceDiffers`).
10. **Benchmarks (Criterion), baseline first.** `advance` latency, recovery of 1,000 non-terminal runs, timeline
    query, startup with 10,000 historical runs; targets are written only after measurement (PRD §24).

### Acceptance traceability

Each PRD §28 criterion gets a row in `docs/development/acceptance-matrix.md` naming its test(s); the MVP
covers §28.1, §28.2, §28.3 (except nested), §28.5, §28.7 (single-run), §28.8 partly.

## 6.10 Phased delivery

| Phase (wave step) | Scope | Exit criteria |
|---|---|---|
| **P0** (7.0) | ADR `workflow-engine` (decider/reactor, leaf-crate split, definition format, `TurnBinding`, approval subject, outbox/sweep decision, ownership via CAS); decide the owner questions (§6.12); **fix G5** (security) as a separate small change; investigation report mapping §5.1 | ADR accepted; G5 test added; contracts reviewed |
| **P1 = MVP** (7.1, 7.2a-d, 7.4c minimal, 7.6 partial) | Contracts (domain, ports, events, protocol, memory impls, contract suites); `craft-workflows` definition/validation/registry/fingerprint/declarative decider; storage migration `0002`; engine + reactor + startup recovery; `TurnBinding` (G1), `record_phase_signal` (G6), gate approval subject (G2), `WriteOp` additions (G4), `wake_at` timers (G8); bounded progress-aware retry; pause/resume/cancel/retry/skip; durable approval and input; run budgets; server handlers; SDK; CLI; TUI status, commands, approval/input reuse, panel v1; `code_plan` declarative; docs; crash matrix, concurrency, recovery, security tests, scenarios A, B, D, E | Crash matrix green for all scenarios; a second client can attach, approve and resume; `code_plan` completes against `MockedProvider`; no TUI-owned state; gates in §29 of the PRD pass |
| **P2** (7.3, 7.4a) | Nested workflows (run chain, return packet, ceiling and budget inheritance, depth/cycle limits); agent tools (`list/get/status/enter`); custom decider trait hardening with `goal_flow`; checkpoints API; scenario C | `goal_flow` runs through the same engine with no engine change; nested recovery tests |
| **P3** (7.4b, 7.5) | `FanOut` over delegations (`parallel_code_plan`, worktrees via existing systems), join policies; timeline completeness; replay modes (inspection, deterministic simulation, branch, comparison), diagnostic export; `create_workflow` with staged publication; scenario F | Replay of a recorded run reproduces transitions with providers disabled; branch leaves the original untouched |
| **P4** (7.6) | Benchmarks and measured targets; docs complete (authoring, invocation, recovery, replay); remaining PRD §28 rows; hooks; scheduler hook beyond the idempotency key if the automation wave exists | Acceptance matrix complete; quality gates green |

### Recommended MVP scope (summary)

**In:** single-session durable runs; declarative TOML definitions with agent, gate and input phases; named-outcome
transitions with bounded loops; durable completion signals, approvals and input; progress-aware bounded retries;
run budgets and capability intersection; pause/resume/cancel/retry/skip; crash recovery at startup;
protocol, SDK, CLI and a thin TUI; `code_plan` as the proof workflow; the crash matrix.
**Out:** nested and parallel workflows, custom deciders, agent-facing workflow tools, checkpoint branching and replay
modes, `create_workflow`, hooks, packages, scheduler beyond the idempotent start key.

## 6.11 Risks

| Risk | Mitigation |
|---|---|
| Per-turn binding (G1) touches the agent loop and turn record | Land it first behind a flag with its own tests; MVP phases can fall back to a dedicated child session per phase if the owner rejects G1 (more isolation, no shared conversation) |
| Level-triggered sweep cost with many runs | `active` partial indexes; wake hints; measure before adding a dirty flag |
| Reactor and supervisor both recover on startup | Fixed order (supervisor first); the reactor only reads settled turns; tested in the crash matrix |
| Definition language grows into a programming language | Named outcomes only in MVP; predicates (if any) limited to comparisons over validated structured output, no loops, no functions |
| Prompt injection through project definitions or repository text | Provenance-labelled untrusted data; narrowing-only capabilities; approvals bound to run, phase and action; headless never auto-approves |
| Context bloat | Hard size limit, artifact offload, patch-only updates |
| Event volume | One event per transition/attempt, no per-token events; ephemeral streams stay ephemeral (ADR 0015) |
| Child delegation widening permissions (G5) | Fix and test before any workflow uses `spawn_child` |
| Divergence between PRD wording and the decider model | ADR records the mapping of PRD §5.2/§7.3 terms to triggers; PRD gets an addendum rather than silent drift |

## 6.12 Open questions for the owner

1. **Definition format.** TOML (recommended, matches `craft-config`, wave plan default) vs YAML (PRD example) vs
   JSON only. YAML adds a dependency and ambiguity (norway problem, anchors).
2. **Phase turn modelling (G1).** Persist a `TurnBinding` on the turn (recommended; shared conversation, small
   runtime change) or run every phase in a child session (no runtime change, no shared conversation)?
3. **Approval subject (G2).** Accept making `turn_id`/`runtime_id` optional on `ApprovalRequest` via a
   subject enum, or model gates as agent-called approval tools only (loses declarative `Gate` phases)?
4. **Reactor trigger (G3).** Level-triggered sweep + wake hints only (recommended), or add named outbox consumers now?
5. **Failure disposition.** Recoverable failures land in `Paused{reason}` (agenthicc precedent, recommended) vs
   `Failed` terminal with an explicit `retry` creating a new run. PRD §6.4 lists both `Failed` and `Interrupted`.
6. **Trust for project-local definitions.** Data-only plus narrowing-only plus untrusted-text labelling, and do
   we also require workspace trust before a project definition may start?
7. **Custom deciders.** Compiled-in only for Wave 7 (recommended); is a future out-of-process or WASM decider
   boundary wanted, and should the trait be designed to allow it (`Decision` as plain serde data)?
8. **Transition conditions.** Named outcomes only (recommended) or a small predicate language over structured output?
9. **Headless gate policy.** Default `pause` with a deadline then `fail`, or `fail` immediately? (Never auto-approve.)
10. **Nested workflow placement.** Same session sequentially (recommended, shared conversation) or always a child session?
11. **Run ownership (C4).** Accept CAS + idempotent effects instead of a separate run lease?
12. **Budget scope and granularity.** Enforce time/cost at `advance` and per-turn slice only, or also stop a running turn mid-flight on a run-level breach?
13. **Base workflow selection.** Where does "default workflow for this session" live (session setting, client convention) given `TurnService` must stay workflow-agnostic?
14. **Definition retention.** Keep every stored version forever or garbage-collect versions unreferenced by non-terminal runs?
15. **Context limit.** Default run-context byte limit (proposal 256 KiB) and artifact offload threshold.
16. **ADR 0007.** Confirm the leaf-crate split (pure `craft-workflows`, services in `craft-application`) rather than amending the ADR.
17. **Security fix first.** Schedule the G5 `tool_permissions` attenuation fix independently and ahead of Wave 7?
18. **User turns during a run.** While a run is active in a session, are direct user turns queued until the run waits or pauses, steered into the active attempt, or allowed to interleave (agenthicc claims queued input at tool boundaries)?
19. **Scope of "irreversible".** Is a per-phase `irreversible` flag enough for PRD §14.6, or should tool side-effect classes alone decide (existing `classify_incomplete`)?

## 6.13 Documentation and follow-up work

* New: `docs/adr/0018-workflow-engine.md` (number to be confirmed at merge), `docs/architecture/workflows.md`
  (engine, state machines, recovery), `docs/extensions/workflows.md` (authoring, validation, provenance),
  `docs/api` additions (methods, events, errors), `docs/development/acceptance-matrix.md` rows.
* Updated: `docs/architecture/component-boundaries.md` (workflow engine row, leaf split), `persistence.md`
  (0002 tables), `orchestration.md` (G5 correction and workflow relationship), `event-model.md` catalog,
  `prds/02-wave-plan.md` status log, `CHANGELOG.md`, README feature list.
* Proposed PRD 05 addendum (not silent drift): §5.2/§7.3 (decider model), §14.5 (ownership by CAS),
  §6.8 (checkpoints as snapshots), §20 (method names), §12.2 (frames as projections).


