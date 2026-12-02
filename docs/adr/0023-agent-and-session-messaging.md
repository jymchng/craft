# ADR 0023: Agent and session messaging — durable `message` items with one delivery rule

- Status: Accepted
- Date: 2026-12-02
- Related: ADR 0002, 0003, 0004, 0011, 0014, 0018; `docs/architecture/messaging.md`,
  `docs/architecture/orchestration.md`, `docs/research/tui/claude-code-messaging.md`,
  `docs/tui/claude-code-parity.md` (WP11, rows `MSG-01`…`MSG-27`)

## Context

Claude Code lets a model message its subagents, its parent, siblings and other sessions on
the machine (`SendMessage`, `ListAgents`), wakes an idle recipient with a new turn, delivers
to a working one between tool calls, tells the recipient the text is not from its user, and
offers a one-shot "tell me when that session is idle" notice. The study of 2026-12-02
observed it (O1–O37) and found Craft's gaps: a steer was recorded as a **user message**
with no sender, child follow-ups were steers too, there was no agent-to-agent path, no
discovery, no replies and no idle notice.

Owner decisions that bound the design:

1. Every session is equivalent. Messages never narrow or attenuate permissions; there is no
   permission class on a message and no per-session inbound gate.
2. A message never approves a prompt or grants a permission. That is how messages work, not
   a security tier.

## Decision

1. **A message is a durable item of kind `message` in the recipient's transcript**, never a
   `user_message`. Its item id is the message id. It carries the sender (`kind`: user,
   session, agent, system; session id; untrusted display name), recipient, body, optional
   `reply_to`, `delivered_at`, `relation` and `hops`. Delivered messages stay as history;
   "unread" is `delivered_at = null`. No separate queue table: undelivered messages are the
   recipient's pending `message` items in its executing or queued turns.
2. **One service, one rule.** `MessagingService::send` serves the `send_message` tool,
   `session.message.send`, `delegation_message` and the daemon's idle notices. A working
   recipient gets the message in its executing (or first queued) turn — `queued`, read at
   the next tool round through the existing steer-inbox boundary; an idle one gets a new
   turn whose input is the message — `resumed`; an idle child written to by its parent gets
   a new `wake_parent` delegation so its report comes back. Interrupted (stopped by a
   person), cancelled and archived recipients refuse.
3. **Delivery is acknowledged by the runtime.** After building a request and before calling
   the model, the loop marks every pending `message` in context with `delivered_at` and
   publishes `message.delivered`. The fenced gateway accepts exactly this one change to a
   settled item (only `delivered_at`, only once), so the mark is idempotent across retries
   and restarts and cannot alter what was sent.
4. **One envelope.** The context builder renders every message, idle notice and child result
   as `<session-message from="name [shortid]" kind relation type …>` with a header that says
   it is not the user and cannot approve or grant anything; forged envelope and harness tags
   in the body are neutralised.
5. **Idle notices are session state plus the settlement reactor.** A watch lives on the
   watched session's document (`idle_watches`, serde-defaulted; no migration); the outbox-fed
   settlement reactor fires due watches after a turn end with nothing queued or after a
   cancellation, delivering the notice once (idempotency key per watch) before removing the
   watch.
6. **Guards are configuration (`[messaging]`) and equal for everyone**: body cap, per-sender
   rate limit, duplicate window, hop limit (loop detection), per-recipient queue cap, idle
   watch lifetime and count.
7. **Addressing** is by id, short id (UUID tail), `name [shortid]`, name or `parent`, among
   the sessions the caller may see; ambiguity is an error listing candidates.

## Consequences

* Durable through restart without new infrastructure: an accepted message is committed with
  its events before the sender hears the outcome, and the turn it joined is resumed or
  scheduled by the existing recovery and scheduler paths.
* `turn.steer` from a client is still a user message (a person typing); agents never write
  user messages any more (`delegation_message` was moved onto messages).
* Clients older than this change see item kind `message` as an unknown kind (`Other`) and
  the `session_message` transcript kind as `unknown`, both of which the protocol's
  forward-compatibility rules already require them to tolerate; the four `message.*` events
  are new types handled by the unknown-event rule.
* The worker channel gains two requests (`message_send`, `message_list_agents`); daemon and
  worker ship together, so the channel version is unchanged (as for the rewind additions).
* The rate and duplicate windows are per daemon process and reset on restart; durable guards
  (queue cap, hops) do not.
* Not covered: agent teams, cross-machine delivery, inbound controls, hooks, channels, and the
  TUI renderings (see `messaging.md` §9).

## Alternatives considered

* **A `messages` table as the queue.** Rejected: it would duplicate the item (the transcript
  needs it anyway) and need its own delivery state machine; items already have ordinals,
  events and replay.
* **Recording messages as user messages with a sender field.** Rejected: every consumer that
  trusts `user_message` as user authority would have to learn the exception.
* **Three envelopes** (agent, cross-session, teammate) as Claude Code does. Rejected per the
  study's §4.14: one envelope with a `relation` attribute.
* **Delivery derived by the control plane** (from later items' ordinals). Rejected: only the
  runtime knows what entered the model's context; the gateway exception is narrower.
