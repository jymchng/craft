# CI and releases

What CI checks, how to reproduce each job locally, and how to cut a release.
Decisions behind it: [ADR 0020](../adr/0020-release-packaging.md) (release and CI) and
[ADR 0009](../adr/0009-nox-vs-cargo-automation.md) (`make` targets wrap Cargo).

## Workflows

| File | Runs on | Purpose |
|---|---|---|
| `.github/workflows/ci.yml` | pushes to `main`, pull requests, merge queue, weekly (Monday 04:17 UTC), manual | Quality gates |
| `.github/workflows/release.yml` | tags `v*`, manual (dry run) | Build and publish release archives |
| `.github/actions/setup-rust` | used by both | Toolchain from `rust-toolchain.toml` (or an explicit one), extra targets, Cargo cache |

Coverage runs in its own workflow, maintained separately.

## CI jobs

Every job is required unless marked otherwise. Run the "Locally" command from the repository root.

| Job | What it runs | Timeout | Locally |
|---|---|---|---|
| Workspace hygiene | `Cargo.lock` matches the manifests (`cargo metadata --locked`); every crate is in a test group | 10 min | `make check` (also runs `cargo check`) |
| rustfmt | `cargo fmt --all -- --check` | 10 min | `make fmt-check` |
| clippy | `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` | 45 min | `make clippy` |
| rustdoc | `cargo doc --locked --workspace --all-features --no-deps` with `RUSTDOCFLAGS="-D warnings"` | 30 min | `make docs` |
| MSRV | `cargo check --locked --workspace --all-targets --all-features` with the toolchain named by `rust-version` in `Cargo.toml` | 45 min | `make msrv` |
| cargo-deny (advisories) | RustSec advisories. **Not blocking on pull requests**; blocking on `main` and in the weekly run | 15 min | `cargo deny --all-features check advisories` |
| cargo-deny (bans licenses sources) | License allow-list, duplicate versions (warnings), crates.io only (`deny.toml`) | 15 min | `cargo deny --all-features check bans licenses sources` |
| test (core) | `scripts/test-group.sh core` | 40 min | `make test-group GROUP=core` |
| test (services) | `scripts/test-group.sh services` | 50 min | `make test-group GROUP=services` |
| test (server-clients) | `scripts/test-group.sh server-clients` | 40 min | `make test-group GROUP=server-clients` |
| test (e2e, real binaries) | `scripts/test-group.sh e2e` | 60 min | `make test-group GROUP=e2e` |
| macOS (best effort) | build `craft` and `craft-daemon`, then the core and e2e groups on `macos-15`. `continue-on-error`: shown, never blocking | 60 min | — |

`make ci` runs the required jobs in sequence. `cargo-deny` is installed with
`cargo install --locked cargo-deny` (CI uses 0.20.2).

### Test groups

`scripts/test-group.sh` is the single owner of the split; `--list` prints it.

| Group | Crates |
|---|---|
| `core` | domain, protocol, config, observability, permissions, artifacts, git, execution, provider, provider-testing, tools, mcp, skills |
| `services` | application, storage, runtime, workflows, replay |
| `server-clients` | server, client, tui |
| `e2e` | daemon, cli, worker, e2e (the composition roots and the suites that run the real `craft` and `craft-daemon` executables) |

Crates that are not in the workspace are skipped, so the list may name crates still on
integration branches. A new crate must be added to a group: the hygiene job fails with
`crate <name> is in no test group` otherwise. Each group is one `cargo test --locked
--all-features -p ...` invocation, so features unify within a group as they would in a
workspace-wide run.

### What never runs in CI

- Ignored tests. Nothing passes `--ignored` or `--include-ignored`, and no `CRAFT_LIVE_*`
  variable is set, so the live provider suites stay off
  ([live-testing.md](live-testing.md)).
- Benchmarks (`cargo bench`).
- Release builds, except in the release workflow.

### Toolchain, caching and pinning

- The toolchain comes from `rust-toolchain.toml` (`stable`, with rustfmt and clippy), installed
  by `rustup toolchain install`. The MSRV job overrides it with `RUSTUP_TOOLCHAIN`.
- `Swatinem/rust-cache` keeps one cache per job kind. Only runs on `main` save caches; pull
  requests restore them.
- Every third-party action is pinned by full commit SHA with its version in a comment. To
  update one, resolve the new tag to its commit
  (`gh api repos/<owner>/<repo>/commits/<tag> --jq .sha`) and change both.
- Workflows have `contents: read`; only the release publish job gets `contents: write`.
- `actionlint` checks the workflow files: `actionlint` from the repository root.

### Known sources of red builds

- **`Cargo.lock` out of date.** Every Cargo command in CI uses `--locked`. After changing
  dependencies or adding a crate, run any Cargo command locally and commit the updated
  `Cargo.lock`.
- **Wall-clock assertions.** A few tests assert latency or timing bounds (listed in
  `prds/02-wave-plan.md`, "Full workspace run"); on a slow or overloaded runner they can fail.
  Re-run once; if a test fails twice, treat it as a real failure or make it deterministic.
- **New advisories.** The weekly run fails when RustSec publishes an advisory for a dependency.
  Update the dependency, or add an `ignore` entry with a `reason` to `deny.toml` after review.

## Cutting a release

1. On `main`, with CI green:
   1. Set the new version in `Cargo.toml` (`[workspace.package] version`). Every crate inherits
      it.
   2. In `CHANGELOG.md`, rename `## [Unreleased]` to `## [X.Y.Z] - YYYY-MM-DD` and start a new,
      empty `## [Unreleased]` above it.
   3. Run any Cargo command so `Cargo.lock` picks up the version, then commit:
      `chore(release): X.Y.Z`.
2. Optional dry run: run the Release workflow manually (`gh workflow run release.yml`). It builds
   and uploads every archive as a workflow artifact and publishes nothing.
3. Tag and push: `git tag -a vX.Y.Z -m "craft X.Y.Z" && git push origin vX.Y.Z`.
4. The Release workflow:
   1. checks that the tag equals `v` + the workspace version, and extracts the `## [X.Y.Z]`
      section of `CHANGELOG.md` (it fails if the section is missing or empty);
   2. builds and packages each target with `scripts/release/package.sh` (each binary must report
      the version through `--version`);
   3. publishes a GitHub release with the archives, their `.sha256` files, `SHA256SUMS` and
      `install.sh`. A version with a `-` suffix (`0.2.0-rc.1`) becomes a pre-release.
5. Check the release page, then install it on a clean machine:
   `curl -fsSL https://github.com/jymchng/craft/releases/download/vX.Y.Z/install.sh | sh -s -- --version X.Y.Z`.

A failed tier-2 target (macOS) does not block the release; its archive is simply missing. A
failed tier-1 target (Linux x86_64 or aarch64) fails the publish job and nothing is published.
To retry after fixing the cause on `main`, delete the tag (`git push --delete origin vX.Y.Z`,
`git tag -d vX.Y.Z`) and tag again. Never move a tag whose release was already published; release
a new patch version instead.

### Building a release archive locally

```bash
make package                                  # host target, into dist/
scripts/release/package.sh --target aarch64-unknown-linux-gnu --no-smoke-test   # cross, if set up
scripts/release/version.sh                    # the workspace version
scripts/release/changelog-section.sh 0.1.0    # the release notes of a version
```

`package.sh --no-build` packages binaries already in `target/<triple>/release` (or
`target/release`).
