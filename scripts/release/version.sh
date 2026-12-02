#!/usr/bin/env bash
# Print the workspace version, or check that a release tag matches it.
#
# The version comes from `[workspace.package] version` in the root Cargo.toml,
# read through Cargo (the `craft-cli` package inherits it), so this script and
# the binaries' `--version` can never disagree.
#
# Usage:
#   scripts/release/version.sh                 # print e.g. 0.1.0
#   scripts/release/version.sh --check-tag v0.1.0

set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"

workspace_version() {
    local id
    # `cargo pkgid` prints `path+file:///.../craft-cli#0.1.0` or
    # `...#craft-cli@0.1.0`; the version follows the last `#` or `@`.
    id="$(cd "$root" && cargo pkgid -p craft-cli)"
    printf '%s\n' "${id##*[#@]}"
}

case "${1:-}" in
    "")
        workspace_version
        ;;
    --check-tag)
        tag="${2:?usage: version.sh --check-tag <tag>}"
        version="$(workspace_version)"
        if [ "$tag" != "v$version" ]; then
            echo "error: tag $tag does not match the workspace version $version (expected v$version)" >&2
            exit 1
        fi
        echo "ok: tag $tag matches the workspace version"
        ;;
    -h | --help)
        sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'
        ;;
    *)
        echo "unknown argument: $1" >&2
        exit 2
        ;;
esac
