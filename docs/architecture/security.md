# Security

This document records security-relevant design decisions. Sections are added by
the subsystems that own them.

## Secrets and redaction

Relevant PRD sections: 12.5 (credential management), 21.4 (sensitive
information), 22.1 (logging).

### Principles

1. **Do not store secrets in configuration.** `craft-config` has no field that
   can hold a credential value. Credentials are `CredentialRef` values:
   `{ env = "NAME" }`, `{ keyring = "service/account" }` or
   `{ file = "/path" }`. Validation rejects literal secrets (provider key
   formats, tokens, PEM private keys, URLs with embedded passwords, secret-named
   keys with literal values) and reports them without echoing the value.
2. **Do not hold secrets in ordinary types.** Code that loads a credential wraps
   it in `craft_observability::Secret<T>`. Its `Debug` and `Display` print
   `[REDACTED]`, its `Serialize` writes the string `"[REDACTED]"` (so a secret
   can never round-trip into an event payload or API response), and the value is
   reachable only via the explicit, greppable `expose()` / `into_inner()`.
   `Deserialize` is transparent so a secret can be read from input.
3. **Scrub at output boundaries.** Logs, event payloads and diagnostics pass
   through a `Redactor` before they leave the process or are persisted.
   Redaction is defence in depth: it must not be the reason a secret is
   considered safe to log.
4. **Repository content is untrusted.** Project and workspace configuration files
   may set only `agent` and `session` unless the user explicitly trusts the
   repository, so a cloned repository cannot start MCP servers, relax the
   permission policy, or redirect a provider (see
   [configuration](../getting-started/configuration.md#trust-model-for-project-and-workspace-layers)).

### What the `Redactor` scrubs

| Mechanism | Examples |
|-----------|----------|
| Provider and platform keys | `sk-ant-...`, `sk-...` (must contain a digit), `ghp_`/`gho_`/`ghu_`/`ghs_`/`ghr_`, `github_pat_`, `xox[abprs]-`, `xapp-`, AWS access key ids (`AKIA`, `ASIA`, ...), `AIza...`, Stripe `sk_live_`/`rk_live_`, `npm_`, `hf_`, JWTs |
| HTTP headers | `Authorization:` and `Proxy-Authorization:` values (scheme kept: `Bearer [REDACTED]`), `Cookie:` / `Set-Cookie:`, bare `Bearer <16+ chars>` |
| PEM private key blocks | `-----BEGIN ... PRIVATE KEY-----` through `END` (or end of input if truncated) |
| URL credentials | `scheme://user:password@host` |
| Named values | `KEY=value`, `key: value`, `"key": "value"`, query strings (`?token=...`), JSON-escaped forms, where the key names a secret (`password`, `passwd`, `secret`, `token`, `api_key`, `access_key`, `private_key`, `client_secret`, `credential`, `cookie`, ...; camelCase and kebab-case included) |
| Registered literals | Exact secret values registered at runtime with `Redactor::register_secret` (minimum 6 characters), wherever they appear |
| Custom patterns | `observability.redaction.extra_patterns` (regex; size-limited; must not match the empty string) |

Replacement markers are `[REDACTED]` or `[REDACTED:<kind>]`. Redaction is
idempotent.

JSON values (`redact_value`) are scrubbed structurally: strings are scrubbed as
text; any value under a sensitive object key is replaced, including every scalar
of a sensitive sub-object; `{"name": "AWS_SECRET_ACCESS_KEY", "value": "..."}`
pairs are redacted by name.

Deliberate non-matches (to avoid corrupting legitimate output): token *counts*
and usage (`max_tokens`, `input_tokens`, `token_count`), metadata
(`token_type`), credential *references* (`api_key_env`, `token_file`), values
that are references or code (`$VAR`, `<placeholder>`, `foo(`), `null`/`true`/
`false`, and `sk-` strings without any digit (kebab-case words).

### Where redaction is applied

* **Logs**: `init_tracing` wraps stderr and file writers in
  `RedactingMakeWriter`. Each formatted record is buffered and scrubbed as a
  unit, so the message, every field and multi-line content are covered no matter
  which crate emitted them.
* **Events and API payloads**: producers should pass payloads through
  `Redactor::redact_value` before persisting or publishing events, and tool
  output through `redact_str`. The event store and server crates own that
  integration. Register credentials resolved at runtime
  (`TracingGuard::redactor().register_secret(...)`) so exact-value scrubbing
  works even for secrets with no recognisable shape.
* **File references** (`turn.start` `input.references`): the daemon's
  workspace inspector reads the file through the executor's path policy (root
  confinement, symlink checks, the sensitive-path denylist, `.git` refused)
  and runs `redact_str` over the text before it is stored on the user message
  and shown to the model. The model sees the content framed as data, not
  instructions; it is still untrusted repository content.

### Known limitations

* Redaction is heuristic. A secret with no recognisable shape, no secret-named
  key and no registration will not be caught. Space-separated flags
  (`--password hunter2`) are not detected.
* Prose such as `the password: is required` redacts the word after the colon;
  this is accepted in favour of not leaking.
* ANSI colour is disabled in logs because escape sequences between key and value
  defeat key-based matching.
* `Secret<T>` does not zeroise memory on drop (requires `unsafe` or an extra
  dependency, neither allowed in this workspace). Core dumps and swap are out of
  scope.
* Environment-variable and keyring resolution is not implemented in
  `craft-config`; the credential layer that resolves references must wrap the
  results in `Secret` and register them with the redactor.
