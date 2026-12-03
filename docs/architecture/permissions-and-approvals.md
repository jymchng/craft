# Permissions and approvals

Crate: `craft-permissions` (adapter layer; depends on `craft-domain` and
`craft-observability` only, see ADR 0007). Relevant PRD sections: 16 (permissions
and approvals), 21 (security), 13.2 (tool lifecycle), AC-009, AC-010, AC-018;
PRD 04 sections 8.2 (permission history) and 8.3 (replay side effects).

## Shape

```text
craft-tools / craft-runtime
        |  authorize(PermissionRequest, &AuthContext)
        v
 PermissionBroker  ----------------------------------------------+
   |   \__ PolicyEngine (pure, deterministic)  <- matcher        |
   |                                                             |
   +--> PolicyStore   (rules: configured + granted)              |
   +--> ApprovalSink  (durable approvals, atomic decisions)      |
   +--> AuditSink     (who / what / which policy / decision)     |
   +--> Clock, Redactor                                          |
                                                                 |
 control plane (craft-application + craft-storage) implements ---+
 the three sinks over the database and the event log
```

The broker is the **single choke point** (PRD 16.1). It owns no authoritative
state: dropping it, or restarting the process, loses nothing, because policies,
approvals and the audit trail live behind the three traits. A remote worker
implements the same traits through the worker gateway, so the permission logic
runs unchanged in the embedded and the remote case.

## Request and result

`PermissionRequest` carries the policy facts: scopes (`session`, `project`,
`workspace`, agent), `PermissionCategory`, tool id, a `Target` (`None`,
`Command`, `Path`, `Network`), an optional tool-assessed risk and the workspace
root. `AuthContext` carries what an approval request needs: turn, runtime,
tool execution, requesting agent, the `ApprovalRule`, the approval TTL and an
optional fencing token.

`authorize` returns one of:

| Result | Meaning |
|---|---|
| `Granted { evaluation, permit }` | Run it. `permit` is an `ExecutionPermit`. |
| `Denied { evaluation, cause }` | Do not run it. `cause` is `Policy`, `ApprovalRejected`, `ApprovalExpired` or `ApprovalCancelled`. |
| `Pending { approval_id, request }` | A human must decide. Wait with `wait_for_resolution`. |

Every `Err` also means "do not run it": the broker fails closed on policy-store,
approval-store and (for grants) audit failures.

### Deny means the tool never executes

`ExecutionPermit` has private fields, is `#[non_exhaustive]`, has a
`pub(crate)` constructor and is not `Clone` or `Serialize`. The only public way
to obtain one is `Authorization::Granted`. A tool executor that takes an
`ExecutionPermit` can therefore not be called for a denied, pending, expired or
errored request: there is nothing to pass. `permit.validate(&request, now)`
additionally checks that the permit was issued for **this** session, category,
tool and target (SHA-256 fingerprint of the request) and has not expired, which
defeats confused-deputy reuse of a permit for a different command.
Permits live five minutes by default and never outlive the allowing policy.

Intended use in `craft-tools`:

```text
async fn run(permit: ExecutionPermit, req: &PermissionRequest, now) -> ToolResult {
    permit.validate(req, now)?;   // same call, still fresh
    /* execute */
}
```

## Policy evaluation

Policies are `craft_domain::entities::PermissionPolicy` (scope, category filter,
tool/exact-command filter, effect, expiry) plus an optional `TargetPattern`
refinement (`PolicyRule`). The engine resolves them per unit with the domain's
`resolve_policies`:

1. Any applicable **`Deny` wins**, at any scope.
2. Otherwise the **most specific scope** wins: `Session` > `Workspace` >
   `Project` > `Global`; an exact-command filter breaks ties inside a scope.
3. On a remaining tie **`Ask` beats `Allow`**.
4. No applicable policy: the configured **default** (`permissions.default_policy`,
   product default `ask`).
5. Policies with `expires_at <= now` never apply (the boundary instant is
   already expired). An `Allow` evaluation reports the earliest expiry of the
   policies that allowed it.

Scope outranks pattern breadth on purpose: a session-level
`Allow git *` overrides a global `Ask git push *` because the user made the
more local decision. Put guard rails in `Deny` rules, which nothing overrides.

Rules are sorted by policy id before evaluation, so the result never depends on
the order a store returns them in.

`Evaluation::explain()` renders decision, risk, redacted target, reason, policy
ids, hazards and the per-sub-command breakdown. It contains no raw target text:
targets pass through `Redactor` and are truncated, unparseable network targets
are not echoed at all.

### Compound commands

A shell line is split into simple commands; each is resolved separately and the
results combine **most restrictive wins** (`Deny` > `Ask` > `Allow`). `Allow`
needs every sub-command allowed: an allow-rule for `ls` never matches
`ls; rm -rf /`, because the second sub-command is evaluated (and here denied or
asked) on its own. Patterns are never matched against the raw line.

### Tokenizer limits

`matcher::shell` is a conservative tokenizer, not a shell. It understands words,
single/double quotes, backslash escapes, the separators `; && || | |& \n`,
leading `VAR=value` assignments and the harmless redirections `2>&1`,
`>/dev/null`, `</dev/null`. Everything else is a `Hazard` that raises the floor
to at least `Ask` (never `Allow`, even if the default policy is `allow`):

| Hazard | Examples |
|---|---|
| command / process substitution | `$(...)`, backticks, `<(...)` |
| expansion | `$VAR`, `${VAR}`, `$((...))`, `$'\x72m'` |
| other redirections, here-documents | `> file`, `>> f`, `2> f`, `<<EOF`, `<<<` |
| background, subshell, braces | `cmd &`, `(a; b)`, `{a,b}`, `{ a; }` |
| shell keywords | `if`, `then`, `for`, `while`, `!`, `time` |
| `eval`, `source`, `.`, nested shells | `bash -c '...'` |
| environment assignments | `FOO=1 cmd` |
| malformed input | unterminated quote, trailing `\`, NUL/control characters, comments, empty, over 32 KiB, nesting deeper than 4 |

A hazard does **not** hide a command from `Deny` rules. The tokenizer still
extracts the commands inside substitutions and `sh -c '...'` strings, strips
shell keywords and assignments, and the engine also checks the program behind
wrappers (`sudo`, `env`, `nohup`, `timeout`, `xargs`, ...). `rm *` therefore
denies `echo $(rm -rf /)`, `bash -c 'rm -rf /'`, `sudo -u root rm x` and
`FOO=1 rm x`. Extracted commands are only ever used to deny; they can never
make a line allowed.

Known limits (by design): the tokenizer does not expand globs, variables or
aliases, so an allow-rule for a program authorises everything that program does
with its arguments; use `Deny` rules for dangerous flags
(`git push --force *`). Interpreters (`python -c`, `node -e`, `make`) run
arbitrary code; do not allow-list them casually. Shell dialect differences
(csh, fish, PowerShell) are not modelled: the tokenizer targets POSIX `sh`, which
is what the execution backends invoke.

### Patterns

| Kind | Syntax | Notes |
|---|---|---|
| Command | argv words, `*`/`?` inside a word, trailing standalone `*` = any further args | `git status *` matches `git status` and `git status -s`; `cargo test` matches exactly that. The pattern is tokenized itself, so it cannot contain `;`, `|`, `$(...)`, redirections. |
| Path | absolute, or relative to the workspace root; `*`/`?` stay in a segment, `**` crosses segments | Lexically normalised (`.`, `..`, `//`); matches the path **and anything beneath a matching directory**. |
| Network | `[scheme://]host[:port][/path]`, host exact or `*.suffix` (proper subdomains only) | Targets are parsed with the WHATWG URL parser, so `https://ok.example@evil.example/` is `evil.example`. A pattern with a scheme never matches a bare-host target. |
| Tool | glob over the tool id, e.g. `mcp__server__*` | |

Glob matching is dynamic programming (no backtracking), so adversarial patterns
cannot blow up. Path matching is **purely lexical**: it cannot see symlinks. The
tool layer must resolve symlinks and check at open time (no TOCTOU) before
building the request. A path outside the workspace root is never allowed by a
category-wide policy; only a policy with an explicit path pattern may allow it
(otherwise `Ask`, risk at least `High`).

## Approval lifecycle

Consistent with ADR 0004 (approvals stay pending across restarts, decisions are
fenced and atomic):

```mermaid
sequenceDiagram
    autonumber
    participant T as Tool / runtime
    participant B as PermissionBroker
    participant P as PolicyStore
    participant S as ApprovalSink (durable)
    participant A as AuditSink
    participant C as Client (any, attached or not)

    T->>B: authorize(request, ctx)
    B->>P: rules_for(scope)
    B->>B: PolicyEngine.evaluate
    alt Allow
        B->>A: record(evaluation)
        B-->>T: Granted(permit)
    else Deny
        B->>A: record(evaluation)
        B-->>T: Denied
    else Ask
        B->>S: find_by_tool_execution (reuse after retry/recovery)
        B->>S: create(ApprovalRecord)  [durable, publishes approval event]
        B->>A: record(approval requested)
        B-->>T: Pending(approval_id)
        T->>B: wait_for_resolution(approval_id, cancel)
        Note over T,S: runtime may restart here; the approval stays pending
        C->>B: resolve(approval_id, approver, verdict, now)
        B->>S: decide_atomic(id, decision, expected = Pending)
        S-->>B: outcome (exactly one concurrent decision wins)
        B->>A: record(decision)
        opt verdict carries a grant and approver chose "allow for ..."
            B->>P: add_rules(grant)
        end
        B-->>C: Resolution
        B-->>T: Resolved (Approved -> Granted(permit) / otherwise Denied)
    end
```

### Decisions (`resolve`)

* The approver's `AccessLevel` must allow `ResolveApproval` (Owner and Approver
  only; Editor and Observer are refused and the refusal is audited).
* The approval's `ApprovalRule` is enforced: any approver, owner only,
  designated approvers, or N-of-M distinct approvers where **a single rejection
  is a veto**.
* **Atomic**: the sink applies the decision as a compare-and-set
  (`expected_status = Pending`). With 32 concurrent resolvers exactly one is
  applied; the rest fail with `Conflict`. `apply_decision` is the reference
  implementation every sink calls inside its atomic section.
* **Idempotent per approver**: repeating the same decision returns the current
  outcome (`replayed = true`) and writes nothing; the opposite decision is a
  `DuplicateVote` conflict.
* **Expiry**: a decision at or after `expires_at` yields `Expired` and the
  approval becomes `Expired`; it can never become `Approved`
  (`ApprovalStatus` has no such edge). `expire_due(now)` sweeps due approvals;
  `wait_for_resolution` also expires the approval itself when its deadline
  passes, so a waiter never hangs on an abandoned request.

### Waiting

`wait_for_resolution(approval_id, cancel)` re-reads the sink (the source of
truth) in a loop and sleeps on three things: a single bounded `watch` channel
that every state change made through this broker bumps (immediate wake-up),
`min(time to deadline, poll_interval)` (decisions made by another process, and
expiry), and the caller's `CancellationToken`. There is no per-approval channel
to leak. Cancelling the wait leaves the approval pending.

### Recovery (AC-009, AC-010)

When `AuthContext::tool_execution_id` is set, `authorize` first looks for an
approval of that tool execution whose request fingerprint and scopes match:

| Existing approval | Result |
|---|---|
| `Pending` | `Pending(existing id)`, no duplicate is created |
| `Approved` | `Granted` with a fresh permit (source: that approval) |
| `Rejected` | `Denied` |
| `Expired`, `Cancelled`, or a different request | a **new** approval |

So a runtime that restarted while waiting (or after the approval arrived)
resumes without the original client and without asking twice. This does not
override ADR 0004's recovery table: a tool whose side effects may have started
is `needs_intervention` and is never re-authorized or re-run silently by the
runtime.

### Grants ("allow for session / workspace / project / command")

An approver may attach a `GrantSpec` (scope, exact or pattern target, optional
TTL) to an approval. The grant is an ordinary `Allow` `PolicyRule`, evaluated,
expired and audited like configured policy. Safety rules (`grant.rs`):

* built from the **stored approval subject**, never from new model input;
* exact grants reproduce the approved target only (a compound command yields one
  rule per sub-command);
* pattern grants must cover the approved target and be anchored (literal
  program, narrow path, specific host);
* commands with hazards, subjects whose target contained redacted material and
  risk above `GrantLimits::max_risk` (default `High`: no grants for credential
  access or remote execution) are refused;
* only single-approver rules mint grants;
* `GrantLimits::max_ttl` caps lifetime.

A refused grant does not undo the decision; `Resolution::grant_error` says why.

#### Offered scopes

When the broker creates an approval it fills `ApprovalRequest::offered_scopes`
with exactly the scopes an exact grant would be accepted for
(`grant::offered_scopes`: a dry run of `build_grant_rules` per scope, empty for
multi-approver rules, hazardous commands, redacted targets, risk above
`GrantLimits::max_risk`, and capped by `GrantLimits::max_scope`). The field is
stored with the approval row (an additive, serde-defaulted field of the JSON
document; rows written before it read as empty) and reaches clients as
`ApprovalRequest.offered_scopes` (`["once", ...]`). A client therefore never
offers an option the broker would then refuse.

#### Grants through the protocol

`permission.approve {scope}` maps `session` / `workspace` / `project` to a
`GrantRequest` (`expires_at` becomes the grant's TTL; on `once` it is a
validation error). `ApprovalService::decide_with_grant`:

1. refuses, **before deciding anything**, a grant on a rejection, a scope not
   in `offered_scopes`, or an `expires_at` in the past (`validation_error`);
2. decides atomically as before (`ApprovalRepo::decide`);
3. on `Approved`, calls `ApprovalPolicyEngine::create_grant` **before** the
   follow-up batch wakes the runtime, so the next identical call already sees
   the rule;
4. reports the outcome in `DecisionResult::grant` and, on the wire,
   `PermissionDecisionResult.grant {scope, created, policy_ids, refused_code,
   refused_reason}`. A refused grant (or a storage failure, `grant.backend`)
   never undoes the approval. An idempotent repeat creates nothing.

In the daemon `PolicyAdmin` implements `create_grant` with the broker's own
rules (`grant::grant_rules_for_approval` over the stored subject: approved,
single-approver, limits) and persists the rules through the shared
`StoredPolicyStore`. Grants are exact (`GrantTarget::Exact`); pattern grants
remain a broker-API feature. A crash between the decision and the grant loses
only the grant.

## Permission modes

Every session has a durable `permission_mode` (`Session::permission_mode`,
`session.set_permission_mode`, event `session.permission_mode.changed`). The
daemon enforces it: the broker reads it from the session row through
`PolicyStore::permission_mode` on **every** `authorize` (a failed read fails
closed) and passes it to the engine, which applies it after policy
resolution. A client never enforces a mode; it only displays it.

| Mode | Effect on evaluation | Who may select it |
|---|---|---|
| `default` | none | owner, editor |
| `plan` | every mutating category (`FilesystemWrite`, `ShellExecution`, `GitMutation`, `PackageInstallation`, `ProcessManagement`, `ContainerManagement`, `RemoteExecution`, `AgentDelegation`) is **denied** with `ReasonKind::PermissionMode` and `DenialCause::PermissionMode`; the tool result tells the model `plan mode: read-only` (code `permission.plan_mode`). Reads, `NetworkAccess` (the built-in `http_fetch` is a GET) and `CredentialAccess` keep their policy. | owner, editor |
| `accept_edits` | `FilesystemWrite` on a path lexically inside the workspace root whose `Ask` came from the **default policy** becomes `Allow`. Shell, git, network, writes outside the workspace and explicit `ask` rules still ask. | owner (needs `ResolveApproval` as well as `Update`) |
| `bypass` | every `Ask` becomes `Allow` | owner, and only when `[permissions] allow_bypass_mode = true` |

Invariants (property-tested in `tests/modes.rs`):

* a mode never changes a policy `Deny` (a configured `deny` wins in every
  mode, including `bypass`);
* `plan` never yields `Allow` for a mutating category;
* `accept_edits` only ever turns an `Ask` into an `Allow` for
  `FilesystemWrite`;
* `bypass` without the operator switch behaves exactly as `default`, so a
  stored `bypass` mode is harmless after the switch is turned off.

Separation of duties: `Editor` can steer but cannot approve (`authz`). A mode
that pre-approves actions (`accept_edits`, `bypass`) is a standing approval,
so it also requires the right to resolve approvals; an editor can only make a
session *safer* (`plan`) or return it to `default`.

Why `bypass` is off by default: it removes the human from every decision
policy marked `ask` (shell, network, git pushes), for every client attached to
the session, persistently. It is meant for disposable sandboxes. Only the
daemon owner can enable it (`[permissions]` cannot be set by project or
workspace configuration layers), the configuration validator warns when it is
on, and it can never override a `deny` rule.

The mode applies to evaluations **after** the change. Approvals already
pending are not re-evaluated: a pending approval that is later approved still
runs (the resumed tool reads the approval, not the mode). Child sessions start
in `default`; `plan` denies `AgentDelegation`, so a plan-mode session cannot
escape through a child.

## Session scratch directory (policy source `scratch`)

Every session has a private directory under the daemon's state directory
(`<state>/scratch/<session-id>/`, ADR 0030). Actions confined to it are
approved without a prompt, as a named and auditable policy source rather than
a hidden shortcut.

The decision is split so that neither half can be fooled alone:

| Layer | What it establishes |
|---|---|
| Tool layer (`craft_tools::ScratchDirs`, `ToolRuntime`) | **Fact.** Resolves the path, or the command's working directory, canonically through `PathGuard` against the calling session's own directory and attaches a `ScratchScope` to the `PermissionRequest` only when it is inside. A symlink that leaves the directory, a directory that was replaced by a symlink, a sensitive file name (`.env`, keys) and any other session's directory produce **no** scope. |
| Engine (`PolicyEngine::apply_scratch`) | **Decision.** Runs after policy resolution and before the permission mode. It turns an `Ask` into `Allow` with `ReasonKind::Scratch` only when the `Ask` came from the default policy or from the outside-workspace rule. |

Consequences, each covered by `crates/craft-permissions/tests/scratch.rs`:

* a `deny` rule wins, and so does an explicit `ask` rule: the scratch source
  never overrides a decision somebody wrote down;
* hazards (substitution, redirection to an unknown place, unparseable
  commands) keep their `Ask`;
* the permission mode is applied afterwards, so **plan mode still denies**
  writes and commands in the scratch directory, and reads stay allowed;
* a request without a scope is evaluated exactly as before.

What counts as "inside" (`[scratch] auto_approve`):

| Value | Files (`FilesystemRead`, `FilesystemWrite`) | Shell (`ShellExecution`) |
|---|---|---|
| `files_and_shell` (default) | the path is inside the directory | the command's working directory is inside, the command has no wrapper (`sudo`, `env`, nested shells) and no hazard, and every word that names a path (contains `/`, including option values such as `--out=/x`) normalises to a place inside; a word with `~` or a URL scheme is never accepted |
| `files` | as above | follows the usual rules |
| `off` | follows the usual rules | follows the usual rules |

The scope is part of the request fingerprint, so an approval or permit issued
for a scratch request cannot be replayed for a different directory.

The audit trail is the ordinary one. The durable `permission.evaluated` event
records the decision `Allow`, `requires_approval: false` and the reason kind
`Scratch` (the event never carries free text, which could contain the
target); the broker's audit record and `Evaluation::explain()` carry the
sentence `inside the session's scratch directory: approved automatically
(policy source: scratch)`.

**This is a convenience boundary, not a sandbox.** A script the agent writes
to its scratch directory and runs from there executes with the daemon user's
rights and can reach anything that user can; the check constrains what the
*command line* names, not what the program does. That is the same trust the
operator already extends when approving `sh script.sh` in the workspace, minus
the prompt. Operators who want a prompt for every command set
`auto_approve = "files"`; `"off"` removes the source entirely. Isolation
proper is the execution backend's job (containers, remote workers).

The default `files_and_shell` is a recorded owner decision (2026-12-03, ADR
0030): pre-approved commands in the scratch directory run with the daemon
user's full rights.

## Who sees `permission.requested`

`permission.*` events are durable session history. The subscription hub
delivers them to **every** subscriber allowed to see the session, whatever
capabilities it negotiated; only ephemeral stream frames are
capability-gated. `interactive_approval` governs only the server-initiated
`permission.request` call. Observers therefore see that (and why) a session
waits; whether a subscriber may *decide* is answered by authorization on
`permission.approve` (owner / approver). The wire payload is the documented
`PermissionEventPayload { approval }` (projected by the server from the
approval snapshot the domain event carries), plus the legacy flat fields.

## Policy listing

`permission.list_policies {session_id}` (session observer, read only) returns
the session's `permission_mode`, whether `bypass` is enabled, and the rules in
effect: configured rules (`source: config`), workspace / project grants
(`grant`) and session grants (`session`), each with scope, category, tool or
exact command, pattern, effect, expiry and reason. Expired rules are omitted
unless `include_expired`. Nothing secret is listed: configured rules carry
tool names and categories, grants carry targets that passed the redaction
check when they were approved.

## Client follow-up (TUI)

**Status: done in `craft-tui`** (`docs/tui/design.md` §5, §6.1, §7.1, §8;
tests in `crates/craft-tui/src/dispatch/permissions/tests.rs` and
`crates/craft-tui/tests/permissions.rs`). Revoking a grant from
`/permissions` uses `permission.update_policy`, which the daemon does not
implement yet, so the TUI offers it only when the server lists the method.
The list below is what the adoption covers:

1. **Approval prompt options**: read `ApprovalRequest.offered_scopes` (fall
   back to `request_payload_summary.offered_scopes`, then to `["once"]`) in
   `screens/conversation/prompt.rs::offered_scopes`; the deprecated summary
   object is `{"summary", "offered_scopes"}` and goes back to plain text next
   release, so `subject()` should show `summary` as the body.
2. **Grant feedback**: after `permission.approve` with a scope, show
   `PermissionDecisionResult.grant`: "allowed for this session" when
   `created`, otherwise a notice with `refused_reason` (the approval itself
   went through).
3. **Mode indicator**: show `Session.permission_mode` in the status line /
   header (e.g. `plan`, `accept edits`; `bypass` in the error colour) and
   update it from `session.permission_mode.changed`.
4. **Mode switching**: enable `/plan` (toggle `plan` <-> `default`) and a
   mode cycle (Claude Code's shift+tab: default -> accept_edits -> plan ->
   default; include `bypass` only when `permission.list_policies` reports
   `bypass_mode_enabled`) through `session.set_permission_mode`; render
   `authorization` / `unsupported_capability` errors as notices.
5. **`/permissions` view**: list `permission.list_policies` items (source,
   scope, effect, category/tool/command/pattern, expiry) with the mode on top.
6. **Capabilities**: nothing to add; `permission.requested` now reaches the
   TUI's capability set (`permission.approve` + `streaming`, no
   `interactive_approval`).

## Audit

`AuditRecord` captures time, kind (`evaluation`, `approval_requested`,
`approval_reused`, `approval_decided`, `approval_decision_refused`,
`approval_expired`, `approval_cancelled`, `grant_created`, `grant_refused`),
session / turn / tool execution / agent / actor, category, tool, **redacted
target**, decision, matched policy ids, risk, approval id, approver and the
approval status, plus a redacted explanation. A `Granted` decision is only
returned if its audit record was written; denials and approval bookkeeping are
best effort (logged on failure) so a broken audit sink cannot be used to
convert a denial into something else. The application layer persists records
and publishes the corresponding events (`permission.*`, see the event catalog).

## Replay and side effects

`profile::ToolPermissionProfile { tool_id, categories, side_effect_class,
default_replay_policy }` is the hook `craft-tools` fills in and the replay
machinery reads (PRD 04 section 8.3, 11.6). `SideEffectClass`
(`PureReadOnly`, `Deterministic`, `Recordable`, `SideEffecting`, `Irreversible`,
`Unknown`) maps to `ReplayPolicy` (`ReexecuteReadOnly`, `ReplayRecordedResult`,
`ReexecuteWithApproval`, `NeverReexecute`, `Custom`); unknown behaviour defaults
to replaying the recorded result and irreversible actions are never re-executed.
These types are local to `craft-permissions` because `craft-domain` does not yet
define them; when it does, `profile.rs` becomes `pub use` re-exports.

## Threat notes

| Threat | Mitigation |
|---|---|
| Model output as policy input (command injection through allow-lists) | Tokenizer + per-sub-command evaluation; hazards force `Ask`; allow never matches through operators (property tested) |
| Hiding a denied command in a substitution, nested shell, keyword or wrapper | Extraction for deny matching; wrapper suffix check |
| Path traversal / `..` games | Lexical normalisation before matching; outside-workspace rule; symlinks are the tool layer's duty |
| URL host confusion (userinfo, backslash, trailing dot, IP forms) | WHATWG URL parsing, lower-casing, dot trimming |
| Approval bypass | `ExecutionPermit` is the only path to execute; fail-closed on every backend error |
| Approving one thing, running another | Permit and approval reuse are bound to a SHA-256 request fingerprint |
| Double or conflicting decisions, replay of a decision | Atomic CAS in the sink, idempotent per approver, domain duplicate-vote rule |
| Late approval of an expired request | Expired is terminal; a new request is required |
| Weak approvers | `AccessLevel` matrix (`Observer`/`Editor` cannot approve) plus rule (owner-only, designated, N-of-M) |
| Over-broad "remember this" | Grant limits above |
| Secrets in diagnostics | Redactor on targets, explanations, reasons and descriptions; raw target stored only when redaction is a no-op; fingerprints are hashes |
| Stale worker | `AuthContext::fencing` is stored with the approval for the sink to validate |
| Resource exhaustion | Command length cap, nesting cap, DP glob matching with bounded input, bounded patterns |
| Scratch pre-approval used to reach outside (traversal, symlink, another session's directory) | Canonical containment in the tool layer before a scope is attached; the engine re-checks lexically; scopes name one session's directory only; `deny`, explicit `ask`, hazards and plan mode still apply |

## Testing

`crates/craft-permissions/tests/scratch.rs` covers the `scratch` policy source
(allowed without a prompt, `deny` and explicit `ask` win, plan mode, hazards,
wrappers, other directories, fingerprint); `crates/craft-daemon/tests/e2e_scratch.rs`
drives it end to end.

`crates/craft-permissions/tests/modes.rs` covers permission modes (including
the property "no mode overrides a policy deny") and offered scopes;
`crates/craft-daemon/tests/e2e_permission_modes.rs` drives plan mode,
accept-edits, a restart and a session grant end to end with the TUI's
capability set.

`crates/craft-permissions/tests`: `engine.rs` (precedence matrix over all 144
policy pairs, expiry boundary, scope specificity, adversarial command lines,
paths, URLs, explanation redaction), `broker.rs` (lifecycle, N-of-M and veto,
owner-only, designated, observer refusal, 32-way concurrent resolution,
exact-expiry, restart/recovery, wait wake/cancel, grants, audit completeness
and secret absence, fail-closed), `properties.rs` (proptests: allow never
matches through operators, tokenizer totality, canonical quoting round-trip,
glob vs reference matcher, path normalisation, host wildcard soundness).
