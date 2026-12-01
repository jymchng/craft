# ADR 0009: Development automation: Makefile and scripts, Nox optional

- Status: Proposed
- Date: 2026-12-01
- Related: PRD 31.1 ("If Nox introduces unnecessary complexity for a Rust-only project,
  document the decision and provide equivalent reproducible commands"); AGENTS 19; CLAUDE 13

## Context

PRD 31.1 asks for Cargo plus "Nox or equivalent reproducible automation", including
`uv run nox -s lint|test|build|docs|ci`. Nox is a Python tool run through `uv`. `craft` is a
Rust-only project: the toolchain is pinned by `rust-toolchain.toml`, and contributors and CI
already need Cargo, `rustfmt` and `clippy`. The repository has no Python code.

## Decision

1. **The canonical automation layer is a `Makefile` that calls Cargo and small POSIX shell
   scripts under `scripts/`.** Python and `uv` are not required to build, test or release
   `craft`.
2. Required targets (names are the stable interface; CI calls exactly these):

| Target | Runs |
|---|---|
| `make fmt` | `cargo fmt --all` |
| `make lint` | `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets --all-features -- -D warnings` |
| `make check` | `cargo check --workspace --all-targets --all-features` and `scripts/check-crate-deps.sh` (ADR 0007) |
| `make test` | `cargo test --workspace --all-features` |
| `make build` | `cargo build --workspace` (and `--release` via `make release-build`) |
| `make docs` | `cargo doc --workspace --no-deps` with `RUSTDOCFLAGS="-D warnings"`; Markdown link check; Mermaid syntax check when tooling is available |
| `make deny` | `cargo deny check` when `cargo-deny` is installed |
| `make migration-test` | Applies migrations to an empty and an N-1 fixture database (once `craft-storage` exists) |
| `make ci` | `lint`, `check`, `test`, `docs`, `deny`, `migration-test`, `build` in that order |

3. **`scripts/` holds logic that does not belong inline in the Makefile**, each script
   `set -euo pipefail`, documented with `--help`, and runnable directly. Windows contributors use
   `cargo` commands directly or WSL; a `justfile`-style alternative is not added to avoid
   two sources of truth.
4. **Nox is optional.** A thin `noxfile.py` MAY be provided for people who prefer the PRD's
   `uv run nox -s ...` entry points; each session only shells out to the matching `make`
   target. It must contain no logic of its own, is not used by CI, and is not a dependency of
   any gate in AGENTS 19. If it is never added, nothing in the project breaks.
5. The PRD's required commands (`cargo fmt --all -- --check`, `cargo clippy ... -D warnings`,
   `cargo test --workspace`, `cargo build --workspace`) are exactly what the targets run; they
   stay documented in `CONTRIBUTING.md` and `AGENTS.md`.
6. CI (GitHub Actions) calls `make ci` steps individually so failures are attributable, using
   the pinned toolchain from `rust-toolchain.toml`.

## Consequences

- Positive: one toolchain, no Python environment, faster onboarding, fewer moving parts in CI.
- Positive: contributors and AI agents run the same commands locally and in CI.
- Negative: deviates from the PRD's literal Nox wording; this ADR is the documented
  justification PRD 31.1 requires.
- Negative: Make is not native on Windows; mitigated by documenting direct Cargo commands and
  keeping each target a thin wrapper.
- Negative: shell scripts need care for portability (macOS/Linux POSIX sh).

## Alternatives considered

| Alternative | Why not chosen |
|---|---|
| Nox via `uv` as the primary layer | Adds Python and uv as hard prerequisites to a Rust-only project |
| `cargo-make` | Extra tool to install; Makefile is ubiquitous |
| `just` | Pleasant, but another tool to install and a second spec to maintain |
| `cargo xtask` (Rust automation crate) | Strong option for complex orchestration; deferred until scripts outgrow shell. Can replace `scripts/` later without changing `make` targets |
| Nothing but README commands | Not reproducible or enforceable in CI |
