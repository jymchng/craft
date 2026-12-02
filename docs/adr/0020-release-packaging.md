# ADR 0020: Release packaging and CI

- Status: Accepted
- Date: 2026-12-02
- Related: PRD 01 §33 (packaging and distribution), PRD 02 Wave 6 "Release", ADR 0009
  (Makefile and scripts), AGENTS §14 (commit `Cargo.lock` for binaries), AGENTS §19 (quality gates)

## Context

`craft` ships three executables: `craft` (crate `craft-cli`), `craft-daemon` and `craft-worker`
(the out-of-process worker, on an integration branch when this was written). PRD 01 §33 asks for
Linux, macOS and Windows binaries, version information, release artifacts and installation
instructions, and leaves the mechanism open. The repository had no CI and no release process.

Facts that constrain the choice:

- One release should contain **all** executables for a platform in one archive: `craft daemon
  start` looks for `craft-daemon` next to the running `craft`, and `craft-worker` belongs with the
  daemon that spawns it.
- The workspace version (`[workspace.package] version`) is the only version; every crate inherits
  it, so `craft --version` and `craft-daemon --version` cannot disagree with the tag.
- The code compiles for macOS: unix sockets with `peer_cred` (Tokio supports it there), `flock`,
  and every `/proc` read is limited to Linux with a documented, weaker fallback elsewhere (the
  pid-reuse guard of `craft daemon`, the post-open path re-check of `craft-execution`). No macOS
  machine runs the tests regularly.
- On Windows the daemon management commands report `unsupported` and there is no unix socket
  transport, so a Windows daemon is not usable yet.
- The runtime relies on unwinding: `craft-runtime`'s worker host runs turns under `catch_unwind`
  and maps Tokio `JoinError::is_panic` to a failed turn, and the TUI isolates extension panics
  the same way. `panic = "abort"` would turn one bad turn into a daemon crash.
- The declared `rust-version` (1.90) was below what the dependency graph needs: `sqlx` 0.9
  declares `rust-version = "1.94"`.

## Decision

### 1. A hand-written release workflow, not cargo-dist

`.github/workflows/release.yml` calls `scripts/release/package.sh` per target and publishes with
the `gh` CLI that GitHub runners ship. The packaging logic lives in the script, so a release
archive can be built and inspected locally (`make package`) exactly as CI builds it.

### 2. Platforms

| Target | Runner | Tier |
|---|---|---|
| `x86_64-unknown-linux-gnu` | `ubuntu-22.04` | 1: required for a release |
| `aarch64-unknown-linux-gnu` | `ubuntu-22.04-arm` (native, no cross toolchain) | 1 |
| `aarch64-apple-darwin` | `macos-15` | 2: built and attached when it succeeds, never blocks a release |

Linux binaries are built on Ubuntu 22.04, so they need glibc 2.35 or newer. Intel macOS and
Windows are not shipped: GitHub is retiring Intel macOS runners, and Windows lacks the daemon
transport. A macOS CI job runs the core and e2e test groups with `continue-on-error`; macOS moves
to tier 1 once that job has been green for a release cycle.

### 3. Artifacts

Per target, `craft-<version>-<target>.tar.gz` containing `craft-<version>-<target>/` with `bin/`
(the executables), `README.md`, `CHANGELOG.md`, any `LICENSE*` file, and `packaging/` (systemd
unit, launchd template, `install.sh`), plus `craft-<version>-<target>.tar.gz.sha256`. The release
also carries `SHA256SUMS` and `install.sh`. Before packaging, every binary runs `--version` and
must print the workspace version.

`packaging/install.sh` picks the target from `uname`, downloads the archive and its checksum over
HTTPS, refuses a mismatch, and copies the binaries into `~/.local/bin` (or `--dir`). It never uses
`sudo`, edits shell profiles, or enables a service. The checksum only detects a corrupted
download; it does not protect against a compromised release (signing is listed below as
follow-up work).

### 4. Version, tag and notes

A release is a tag `v<workspace version>`. The workflow refuses a tag that differs from the
workspace version, and refuses to publish without a non-empty `## [<version>]` section in
`CHANGELOG.md`, which becomes the release notes. Versions with a pre-release suffix
(`0.2.0-rc.1`) are published as GitHub pre-releases. `workflow_dispatch` builds everything
without publishing.

### 5. Release profile

```toml
[profile.release]
lto = "thin"
codegen-units = 1
strip = "debuginfo"
panic = "unwind"
```

- `lto = "thin"` and `codegen-units = 1`: smaller, faster binaries for a modest build-time cost.
  Fat LTO was not chosen because its extra link time buys little for an I/O-bound daemon.
- `strip = "debuginfo"` rather than `strip = true`: release builds carry no debug info anyway, and
  keeping the symbol table keeps function names in panic backtraces (`RUST_BACKTRACE=1`), which
  support depends on. The size cost is a few megabytes.
- `panic = "unwind"`: required by the panic isolation described above.

### 6. MSRV and lockfile

`rust-version` is raised to **1.94**, the highest `rust-version` in the dependency graph (`sqlx`
0.9). The `msrv` CI job checks the whole workspace with exactly that toolchain, so the declared
value can no longer drift. Raising it is a normal change that needs only that job to pass.

`Cargo.lock` stays committed (AGENTS §14). CI, the Makefile and the release build use `--locked`,
so a stale lockfile fails the `Workspace hygiene` job instead of being rewritten silently.

### 7. Publishing to crates.io

No crate is published (`publish = false` for the whole workspace). Every crate still carries
`description`, `license`, `repository` and `rust-version`. The candidates for publication later
are `craft-protocol` and `craft-client`, once the protocol is versioned for external SDK users;
publishing them needs versioned path dependencies and is a separate decision.

### 8. CI

`.github/workflows/ci.yml` runs on pushes to `main`, pull requests, the merge queue and weekly:
workspace hygiene, rustfmt, clippy `-D warnings`, rustdoc `-D warnings`, MSRV, cargo-deny,
tests split into crate groups (`scripts/test-group.sh`), the e2e group as its own job, and the
best-effort macOS job. Third-party actions are pinned by commit SHA with the version in a
comment, the toolchain is installed with `rustup` (no toolchain action), and caches are written
only from `main`. Details and local reproduction: `docs/development/ci.md`.

## Consequences

- Positive: one script builds every archive, locally and in CI; the workflow is short and has no
  generated code to regenerate on upgrades.
- Positive: actions pinned by SHA, minimal permissions (`contents: write` only in the publish
  job), no third-party release action.
- Negative: no Homebrew tap, MSI or `.deb`/`.rpm`; adding them means extending the script or
  revisiting cargo-dist.
- Negative: the installer and archive layout are ours to maintain.
- Negative: no artifact signing or provenance yet.

## Alternatives considered

| Alternative | Why not chosen |
|---|---|
| cargo-dist (`dist`) | Packages per crate (one archive for `craft-cli`, another for `craft-daemon`), while `craft` needs its executables side by side; generates a workflow with tag-pinned actions that must be regenerated on every `dist` upgrade; configuration in `[workspace.metadata.dist]` in the shared root manifest. Its strengths (Homebrew, MSI, npm installers) are not needed yet. |
| `cross` for aarch64 Linux | Native arm64 runners are available to public repositories and avoid a container toolchain for `aws-lc-sys` and other C builds. Remains the fallback if those runners become unavailable. |
| musl static binaries | Needs a musl C toolchain for `aws-lc-sys`; glibc 2.35 covers every supported LTS distribution. Revisit for container images. |
| `softprops/action-gh-release` | A third-party action with `contents: write`; the preinstalled `gh` CLI does the same. |
| `panic = "abort"` | Breaks turn and extension panic isolation. |

## Follow-up

- Sign archives and attach build provenance (`actions/attest-build-provenance`, or Sigstore).
- Add `LICENSE-MIT` and `LICENSE-APACHE` files; the workspace declares `MIT OR Apache-2.0`, but
  the repository ships no license text yet, so archives contain none.
- Add `craft-worker` to the Makefile's and the docs' examples once its crate is on `main`
  (`package.sh` already ships it when the crate exists).
- Promote macOS to tier 1; consider Windows once the daemon has a named-pipe transport and
  service integration.
