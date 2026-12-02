#!/bin/sh
# Install craft from a GitHub release (docs/deployment/install.md).
#
# Downloads craft-<version>-<target>.tar.gz and its .sha256 file, verifies the
# checksum, and copies the binaries (craft, craft-daemon and, when the release
# has it, craft-worker) into the install directory. It never uses sudo, never
# edits shell profiles and never starts or enables a service.
#
# Usage:
#   install.sh [--version <X.Y.Z>] [--dir <path>] [--target <triple>]
#
# Environment (flags win):
#   CRAFT_VERSION      version to install (default: the latest release)
#   CRAFT_INSTALL_DIR  install directory (default: $HOME/.local/bin)
#   CRAFT_REPOSITORY   owner/name on GitHub (default: jymchng/craft)
#
# The checksum is fetched from the same release as the archive: it detects a
# corrupted or truncated download, not a compromised release.

set -eu

repository="${CRAFT_REPOSITORY:-jymchng/craft}"
version="${CRAFT_VERSION:-}"
install_dir="${CRAFT_INSTALL_DIR:-${HOME:?HOME is not set}/.local/bin}"
target=""

say() { printf 'craft-install: %s\n' "$*" >&2; }
die() { say "error: $*"; exit 1; }

while [ $# -gt 0 ]; do
    case "$1" in
        --version) version="${2:?--version needs a value}"; shift 2 ;;
        --dir) install_dir="${2:?--dir needs a value}"; shift 2 ;;
        --target) target="${2:?--target needs a value}"; shift 2 ;;
        -h | --help) sed -n '2,19p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) die "unknown argument: $1 (see --help)" ;;
    esac
done

need() { command -v "$1" >/dev/null 2>&1 || die "$1 is required"; }
need uname
need tar
need mktemp

if command -v curl >/dev/null 2>&1; then
    fetch() { curl --proto '=https' --tlsv1.2 -fsSL --retry 3 -o "$2" "$1"; }
    fetch_stdout() { curl --proto '=https' --tlsv1.2 -fsSL --retry 3 "$1"; }
elif command -v wget >/dev/null 2>&1; then
    fetch() { wget --https-only -q -O "$2" "$1"; }
    fetch_stdout() { wget --https-only -q -O - "$1"; }
else
    die "curl or wget is required"
fi

if command -v sha256sum >/dev/null 2>&1; then
    sha256() { sha256sum "$1" | cut -d ' ' -f 1; }
elif command -v shasum >/dev/null 2>&1; then
    sha256() { shasum -a 256 "$1" | cut -d ' ' -f 1; }
else
    die "sha256sum or shasum is required to verify the download"
fi

if [ -z "$target" ]; then
    os="$(uname -s)"
    arch="$(uname -m)"
    case "$arch" in
        x86_64 | amd64) arch=x86_64 ;;
        aarch64 | arm64) arch=aarch64 ;;
        *) die "no prebuilt binaries for CPU $arch; build from source (README.md)" ;;
    esac
    case "$os" in
        Linux) target="$arch-unknown-linux-gnu" ;;
        Darwin)
            [ "$arch" = aarch64 ] || die "macOS builds are Apple silicon only; build from source"
            target="aarch64-apple-darwin"
            ;;
        *) die "no prebuilt binaries for $os; build from source (README.md)" ;;
    esac
fi

if [ -z "$version" ]; then
    # The latest (non-prerelease) release, from the public REST API.
    api="https://api.github.com/repos/$repository/releases/latest"
    tag="$(fetch_stdout "$api" | sed -n 's/.*"tag_name"[^"]*"\([^"]*\)".*/\1/p' | head -n 1)"
    [ -n "$tag" ] || die "cannot determine the latest release of $repository; pass --version"
    version="${tag#v}"
fi
version="${version#v}"
case "$version" in
    "" | *[!0-9A-Za-z.+-]*) die "invalid version: $version" ;;
esac
case "$target" in
    "" | *[!0-9A-Za-z_.-]*) die "invalid target: $target" ;;
esac

name="craft-$version-$target"
base="https://github.com/$repository/releases/download/v$version"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT INT TERM

say "downloading $name.tar.gz"
fetch "$base/$name.tar.gz" "$work/$name.tar.gz" || die "download failed: $base/$name.tar.gz"
fetch "$base/$name.tar.gz.sha256" "$work/$name.tar.gz.sha256" || die "download failed: $base/$name.tar.gz.sha256"

expected="$(cut -d ' ' -f 1 <"$work/$name.tar.gz.sha256")"
actual="$(sha256 "$work/$name.tar.gz")"
[ -n "$expected" ] && [ "$expected" = "$actual" ] ||
    die "checksum mismatch for $name.tar.gz (expected $expected, got $actual)"
say "checksum ok ($actual)"

tar -xzf "$work/$name.tar.gz" -C "$work"
[ -d "$work/$name/bin" ] || die "unexpected archive layout"

mkdir -p "$install_dir"
for binary in "$work/$name/bin/"*; do
    [ -f "$binary" ] || continue
    dest="$install_dir/$(basename "$binary")"
    # Copy then rename, so a running binary is replaced atomically.
    cp "$binary" "$dest.new.$$"
    chmod 0755 "$dest.new.$$"
    mv -f "$dest.new.$$" "$dest"
    say "installed $dest"
done

case ":${PATH:-}:" in
    *":$install_dir:"*) ;;
    *) say "note: $install_dir is not on PATH; add it to use craft without a full path" ;;
esac
say "craft $version installed. Next: craft init, then craft daemon start (or see docs/deployment/systemd.md)"
