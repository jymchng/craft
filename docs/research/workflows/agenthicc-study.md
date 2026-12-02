# agenthicc workflow engine study (Wave 7 preparation)

Status: complete (desk study of source; nothing was executed).
Date: 2026-12-02.
Feeds: `prds/05-workflows.md`, `prds/02-wave-plan.md` Wave 7 (steps 7.0 to 7.6), the future
`workflow-engine` ADR.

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

<!-- PART-2 -->
