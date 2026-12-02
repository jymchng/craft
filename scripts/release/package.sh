#!/usr/bin/env bash
# Build the release binaries for one target and package them (ADR 0020).
#
# Produces, in <out-dir> (default: dist/):
#   craft-<version>-<target>.tar.gz          the archive
#   craft-<version>-<target>.tar.gz.sha256   its checksum, `sha256sum` format
#
# The archive holds one directory, craft-<version>-<target>/, with:
#   bin/craft, bin/craft-daemon, bin/craft-worker (when that crate exists)
#   README.md, CHANGELOG.md, LICENSE* (when present)
#   packaging/ (systemd unit, launchd plist template, install.sh)
#
# Every packaged binary is run with `--version` and must report <version>, so a
# binary built from a different checkout cannot be shipped by mistake. This
# needs a host that can execute <target> binaries (true for the native CI
# runners; pass --no-smoke-test when cross-compiling).
#
# Usage:
#   scripts/release/package.sh [--target <triple>] [--out-dir <dir>]
#                              [--no-build] [--no-smoke-test]
#
# Without --target the host triple is used. --no-build packages binaries that
# are already in target/<triple>/release (or target/release for the host);
# CARGO_TARGET_DIR is honoured.

set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"

target=""
out_dir="$root/dist"
build=1
smoke_test=1
while [ $# -gt 0 ]; do
    case "$1" in
        --target) target="${2:?--target needs a value}"; shift 2 ;;
        --out-dir) out_dir="${2:?--out-dir needs a value}"; shift 2 ;;
        --no-build) build=0; shift ;;
        --no-smoke-test) smoke_test=0; shift ;;
        -h | --help) sed -n '2,25p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done

host="$(rustc -vV | sed -n 's/^host: //p')"
target="${target:-$host}"
version="$(scripts/release/version.sh)"
target_dir="${CARGO_TARGET_DIR:-target}"

# Package -> binary. craft-cli and craft-daemon are required; craft-worker is
# shipped as soon as its crate is part of the workspace.
required_packages=(craft-cli craft-daemon)
optional_packages=(craft-worker)
binary_of() {
    case "$1" in
        craft-cli) echo craft ;;
        *) echo "$1" ;;
    esac
}

packages=("${required_packages[@]}")
for package in "${optional_packages[@]}"; do
    if [ -f "crates/$package/Cargo.toml" ]; then
        packages+=("$package")
    else
        echo "note: $package is not in this workspace; it is not packaged" >&2
    fi
done

if [ "$build" -eq 1 ]; then
    cargo_args=(build --release --locked --target "$target")
    for package in "${packages[@]}"; do
        cargo_args+=(-p "$package")
    done
    echo "+ cargo ${cargo_args[*]}" >&2
    cargo "${cargo_args[@]}"
    bin_dir="$target_dir/$target/release"
elif [ -d "$target_dir/$target/release" ]; then
    bin_dir="$target_dir/$target/release"
else
    bin_dir="$target_dir/release"
fi

name="craft-$version-$target"
staging="$(mktemp -d)"
trap 'rm -rf "$staging"' EXIT
mkdir -p "$staging/$name/bin" "$staging/$name/packaging"

for package in "${packages[@]}"; do
    binary="$(binary_of "$package")"
    if [ ! -x "$bin_dir/$binary" ]; then
        echo "error: $bin_dir/$binary was not built" >&2
        exit 1
    fi
    install -m 0755 "$bin_dir/$binary" "$staging/$name/bin/$binary"
    if [ "$smoke_test" -eq 1 ]; then
        reported="$("$staging/$name/bin/$binary" --version)"
        case "$reported" in
            *" $version") echo "ok: $reported" >&2 ;;
            *)
                echo "error: $binary --version printed \"$reported\", expected version $version" >&2
                exit 1
                ;;
        esac
    fi
done

for file in README.md CHANGELOG.md LICENSE LICENSE-MIT LICENSE-APACHE; do
    if [ -f "$file" ]; then
        install -m 0644 "$file" "$staging/$name/$file"
    fi
done
cp -R packaging/systemd packaging/launchd "$staging/$name/packaging/"
install -m 0755 packaging/install.sh "$staging/$name/packaging/install.sh"

mkdir -p "$out_dir"
archive="$name.tar.gz"
# Reproducible-ish archive: fixed owner and sorted entries.
tar -C "$staging" --owner=0 --group=0 --numeric-owner --sort=name -czf "$out_dir/$archive" "$name" 2>/dev/null ||
    tar -C "$staging" -czf "$out_dir/$archive" "$name"

(
    cd "$out_dir"
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$archive" >"$archive.sha256"
    else
        shasum -a 256 "$archive" >"$archive.sha256"
    fi
)
echo "packaged $out_dir/$archive"
cat "$out_dir/$archive.sha256"
