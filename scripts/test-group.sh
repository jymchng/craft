#!/usr/bin/env bash
# The GROUP_* arrays are read through indirect expansion in group_crates.
# shellcheck disable=SC2034
# Run the tests of one crate group, or check that the groups cover the workspace.
#
# CI splits `cargo test` into groups so that the slow end-to-end group does not
# delay feedback from the fast ones (docs/development/ci.md). Every workspace
# crate must belong to exactly one group; `--verify` fails otherwise, so a new
# crate cannot silently drop out of CI.
#
# Crates listed here that are not (yet) in the workspace are skipped, so the
# list can name crates that are still on integration branches.
#
# Usage:
#   scripts/test-group.sh <group> [extra cargo test args...]
#   scripts/test-group.sh --list            # print the groups and their crates
#   scripts/test-group.sh --verify          # every crate in exactly one group
#
# Ignored tests (the live provider suites, docs/development/live-testing.md)
# never run: this script does not pass `--ignored` or `--include-ignored`.

set -euo pipefail

GROUPS_ORDER=(core services server-clients e2e)

# Pure libraries, adapters and their contract suites. Fast.
GROUP_core=(
    craft-domain craft-protocol craft-config craft-observability
    craft-permissions craft-artifacts craft-git craft-execution
    craft-provider craft-provider-testing craft-tools craft-mcp craft-skills
)
# Application services, SQLite storage, the agent runtime and workflows.
GROUP_services=(
    craft-application craft-storage craft-runtime craft-workflows craft-replay
)
# Protocol server, SDK and the TUI (in-process servers, loopback sockets).
GROUP_server_clients=(
    craft-server craft-client craft-tui
)
# Composition roots and real-binary end-to-end suites. Slowest.
GROUP_e2e=(
    craft-daemon craft-cli craft-worker craft-e2e
)

usage() {
    sed -n '4,20p' "$0" | sed 's/^# \{0,1\}//'
}

root="$(cd "$(dirname "$0")/.." && pwd)"

# Package names of the workspace members (`members = ["crates/*"]`). The first
# `name = ` line of a manifest is the `[package]` name.
workspace_crates() {
    local manifest
    for manifest in "$root"/crates/*/Cargo.toml; do
        sed -n 's/^name = "\(.*\)"$/\1/p' "$manifest" | head -n 1
    done | sort
}

group_crates() {
    local var="GROUP_${1//-/_}[@]"
    if ! declare -p "GROUP_${1//-/_}" >/dev/null 2>&1; then
        echo "unknown group: $1 (groups: ${GROUPS_ORDER[*]})" >&2
        exit 2
    fi
    printf '%s\n' "${!var}"
}

present_crates() {
    local all
    all="$(workspace_crates)"
    group_crates "$1" | while read -r crate; do
        if grep -qx "$crate" <<<"$all"; then
            echo "$crate"
        fi
    done
}

verify() {
    local assigned status=0 crate count
    assigned="$(for g in "${GROUPS_ORDER[@]}"; do group_crates "$g"; done | sort)"
    while read -r crate; do
        count="$(grep -cx "$crate" <<<"$assigned" || true)"
        if [ "$count" -eq 0 ]; then
            echo "error: crate $crate is in no test group; add it to scripts/test-group.sh" >&2
            status=1
        elif [ "$count" -gt 1 ]; then
            echo "error: crate $crate is in $count test groups" >&2
            status=1
        fi
    done < <(workspace_crates)
    if [ "$status" -eq 0 ]; then
        echo "ok: every workspace crate is in exactly one test group"
    fi
    return "$status"
}

case "${1:-}" in
    "" | -h | --help)
        usage
        exit 0
        ;;
    --list)
        for g in "${GROUPS_ORDER[@]}"; do
            echo "$g: $(present_crates "$g" | tr '\n' ' ')"
        done
        ;;
    --verify)
        verify
        ;;
    *)
        group="$1"
        shift
        packages=()
        while read -r crate; do
            packages+=(-p "$crate")
        done < <(present_crates "$group")
        if [ "${#packages[@]}" -eq 0 ]; then
            echo "group $group has no crate in this workspace" >&2
            exit 1
        fi
        cd "$root"
        set -x
        cargo test --locked --all-features "${packages[@]}" "$@"
        ;;
esac
