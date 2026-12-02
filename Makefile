# Development automation (ADR 0009). Each target is a thin wrapper around the
# command CI runs, so `make <target>` reproduces the CI job of the same name
# (docs/development/ci.md).

CARGO ?= cargo
MSRV := $(shell sed -n 's/^rust-version = "\(.*\)"$$/\1/p' Cargo.toml | head -n 1)
GROUP ?= core

.PHONY: help fmt fmt-check lint clippy check test test-group test-groups docs deny msrv \
	build release-build package ci

help:
	@echo "targets: fmt fmt-check lint clippy check test test-group GROUP=<g> test-groups"
	@echo "         docs deny msrv build release-build package ci"
	@echo "test groups: core services server-clients e2e (scripts/test-group.sh --list)"

fmt:
	$(CARGO) fmt --all

fmt-check:
	$(CARGO) fmt --all -- --check

clippy:
	$(CARGO) clippy --locked --workspace --all-targets --all-features -- -D warnings

lint: fmt-check clippy

check:
	$(CARGO) metadata --locked --format-version 1 > /dev/null
	scripts/test-group.sh --verify
	$(CARGO) check --locked --workspace --all-targets --all-features

test:
	$(CARGO) test --locked --workspace --all-features

test-group:
	scripts/test-group.sh $(GROUP)

test-groups:
	scripts/test-group.sh core
	scripts/test-group.sh services
	scripts/test-group.sh server-clients
	scripts/test-group.sh e2e

docs:
	RUSTDOCFLAGS="-D warnings" $(CARGO) doc --locked --workspace --all-features --no-deps

deny:
	@command -v cargo-deny > /dev/null || { echo "cargo-deny is not installed: cargo install --locked cargo-deny"; exit 1; }
	$(CARGO) deny --all-features --locked check

msrv:
	rustup toolchain install $(MSRV) --profile minimal
	$(CARGO) +$(MSRV) check --locked --workspace --all-targets --all-features

build:
	$(CARGO) build --locked --workspace

release-build:
	$(CARGO) build --locked --release -p craft-cli -p craft-daemon $(if $(wildcard crates/craft-worker/Cargo.toml),-p craft-worker)

# Host-target release archive in dist/, exactly as the release workflow builds it.
package:
	scripts/release/package.sh

ci: lint check test-groups docs deny msrv
