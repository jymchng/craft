#!/usr/bin/env python3
"""Summarise and gate cargo-tarpaulin coverage for the craft workspace.

Reads tarpaulin's JSON report (``target/coverage/tarpaulin-report.json``
by default, produced by ``tarpaulin.toml``) and groups the per-file line
counts by crate (``crates/<crate>/...``).

Subcommands:

  summary   Per-crate table: covered / coverable lines and percentage.
  worst     Least-covered files of one crate (or all crates).
  check     Compare per-crate coverage with the floors in
            ``scripts/coverage-floors.toml``; exit 1 if any measured
            crate is below its floor.

Only the standard library is used (Python 3.11+ for ``tomllib``).
"""

from __future__ import annotations

import argparse
import fnmatch
import json
import sys
import tomllib
from dataclasses import dataclass, field
from pathlib import Path

DEFAULT_REPORT = Path("target/coverage/tarpaulin-report.json")
DEFAULT_FLOORS = Path(__file__).resolve().parent / "coverage-floors.toml"
DEFAULT_CONFIG = Path(__file__).resolve().parent.parent / "tarpaulin.toml"


def load_excludes(config: Path) -> list[str]:
    """``exclude-files`` globs of every table in ``tarpaulin.toml``.

    Tarpaulin already drops these files from the reports it writes; applying
    them again here keeps summaries of older reports (made before a glob was
    added) consistent with the current configuration.
    """
    try:
        data = tomllib.loads(config.read_text())
    except FileNotFoundError:
        return []
    globs: list[str] = []
    for table in data.values():
        if isinstance(table, dict):
            globs.extend(table.get("exclude-files", []))
    return globs


@dataclass
class FileCov:
    path: str
    covered: int
    coverable: int

    @property
    def percent(self) -> float:
        return 100.0 * self.covered / self.coverable if self.coverable else 100.0


@dataclass
class CrateCov:
    name: str
    files: list[FileCov] = field(default_factory=list)

    @property
    def covered(self) -> int:
        return sum(f.covered for f in self.files)

    @property
    def coverable(self) -> int:
        return sum(f.coverable for f in self.files)

    @property
    def percent(self) -> float:
        return 100.0 * self.covered / self.coverable if self.coverable else 100.0


def relative_path(components: list[str]) -> str:
    """Turn tarpaulin's absolute path components into ``crates/...``."""
    parts = [p for p in components if p not in ("/", "")]
    if "crates" in parts:
        idx = len(parts) - 1 - parts[::-1].index("crates")
        parts = parts[idx:]
    return "/".join(parts)


def load_report(path: Path, excludes: list[str] | None = None) -> dict[str, CrateCov]:
    try:
        data = json.loads(path.read_text())
    except FileNotFoundError:
        sys.exit(f"coverage report not found: {path} (run `cargo tarpaulin` first)")
    except json.JSONDecodeError as err:
        sys.exit(f"coverage report is not valid JSON: {path}: {err}")

    crates: dict[str, CrateCov] = {}
    for entry in data.get("files", []):
        rel = relative_path(entry["path"])
        # fnmatch's `*` also matches `/`, like tarpaulin's glob matching.
        if any(fnmatch.fnmatchcase(rel, g) for g in excludes or []):
            continue
        parts = rel.split("/")
        if len(parts) < 2 or parts[0] != "crates":
            # Not a workspace crate file (should not happen with the
            # config's exclude rules); keep it visible rather than drop it.
            crate = "<other>"
        else:
            crate = parts[1]
        crates.setdefault(crate, CrateCov(crate)).files.append(
            FileCov(rel, int(entry["covered"]), int(entry["coverable"]))
        )
    return crates


def cmd_summary(args: argparse.Namespace) -> int:
    crates = load_report(args.report, load_excludes(args.config))
    total_cov = total_all = 0
    print(f"{'crate':<28} {'covered':>8} {'total':>8} {'%':>7}")
    for name in sorted(crates):
        c = crates[name]
        total_cov += c.covered
        total_all += c.coverable
        print(f"{name:<28} {c.covered:>8} {c.coverable:>8} {c.percent:>6.2f}%")
    if len(crates) > 1 and total_all:
        print(f"{'TOTAL':<28} {total_cov:>8} {total_all:>8} {100.0 * total_cov / total_all:>6.2f}%")
    return 0


def cmd_worst(args: argparse.Namespace) -> int:
    crates = load_report(args.report, load_excludes(args.config))
    names = [args.crate] if args.crate else sorted(crates)
    for name in names:
        if name not in crates:
            print(f"{name}: not in report", file=sys.stderr)
            return 1
        files = [f for f in crates[name].files if f.coverable >= args.min_lines]
        files.sort(key=lambda f: (f.percent, -f.coverable))
        print(f"== {name} ({crates[name].percent:.2f}%)")
        for f in files[: args.limit]:
            print(f"  {f.percent:6.2f}%  {f.covered:>5}/{f.coverable:<5}  {f.path}")
    return 0


def cmd_check(args: argparse.Namespace) -> int:
    crates = load_report(args.report, load_excludes(args.config))
    try:
        floors: dict[str, float] = tomllib.loads(args.floors.read_text())["floors"]
    except (FileNotFoundError, KeyError, tomllib.TOMLDecodeError) as err:
        sys.exit(f"cannot read floors from {args.floors}: {err}")

    failures = 0
    for name in sorted(floors):
        floor = float(floors[name])
        if name not in crates:
            # A crate absent from the report was not measured in this run
            # (e.g. a per-crate invocation); that is not a failure.
            print(f"SKIP {name:<28} not in report (floor {floor:.1f}%)")
            continue
        pct = crates[name].percent
        status = "ok  " if pct + 1e-9 >= floor else "FAIL"
        if status == "FAIL":
            failures += 1
        print(f"{status} {name:<28} {pct:6.2f}% (floor {floor:.1f}%)")
    for name in sorted(set(crates) - set(floors)):
        print(f"info {name:<28} {crates[name].percent:6.2f}% (no floor configured)")
    if failures:
        print(f"{failures} crate(s) below their coverage floor", file=sys.stderr)
        return 1
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--report", type=Path, default=DEFAULT_REPORT, help="tarpaulin JSON report")
    parser.add_argument(
        "--config", type=Path, default=DEFAULT_CONFIG, help="tarpaulin.toml whose exclude-files to apply"
    )
    sub = parser.add_subparsers(dest="command", required=True)

    sub.add_parser("summary", help="per-crate coverage table").set_defaults(func=cmd_summary)

    worst = sub.add_parser("worst", help="least-covered files")
    worst.add_argument("--crate", help="limit to one crate (default: every crate)")
    worst.add_argument("--limit", type=int, default=10, help="files per crate (default 10)")
    worst.add_argument(
        "--min-lines", type=int, default=20, help="ignore files with fewer coverable lines (default 20)"
    )
    worst.set_defaults(func=cmd_worst)

    check = sub.add_parser("check", help="enforce per-crate floors")
    check.add_argument("--floors", type=Path, default=DEFAULT_FLOORS, help="TOML file with a [floors] table")
    check.set_defaults(func=cmd_check)

    args = parser.parse_args()
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
