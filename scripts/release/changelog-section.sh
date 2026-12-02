#!/usr/bin/env bash
# Print the CHANGELOG.md section of one version (the release notes).
#
# The section starts at a `## [<version>]` heading (Keep a Changelog) and ends
# before the next `## ` heading. The heading itself is not printed. A missing
# or empty section is an error: a release is not cut without notes.
#
# Usage:
#   scripts/release/changelog-section.sh <version> [CHANGELOG.md]

set -euo pipefail

version="${1:?usage: changelog-section.sh <version> [CHANGELOG.md]}"
root="$(cd "$(dirname "$0")/../.." && pwd)"
changelog="${2:-$root/CHANGELOG.md}"

section="$(awk -v heading="## [$version]" '
    index($0, heading) == 1 { found = 1; next }
    found && /^## / { exit }
    found { print }
' "$changelog")"

# Drop leading and trailing blank lines.
section="$(printf '%s\n' "$section" | sed -e '/./,$!d' | sed -e ':a' -e '/^\n*$/{$d;N;ba' -e '}')"

if [ -z "$section" ]; then
    echo "error: $changelog has no non-empty \"## [$version]\" section" >&2
    echo "hint: move the [Unreleased] entries under \"## [$version] - YYYY-MM-DD\" before tagging" >&2
    exit 1
fi

printf '%s\n' "$section"
