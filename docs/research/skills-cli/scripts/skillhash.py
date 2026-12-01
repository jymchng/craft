#!/usr/bin/env python3 -I
"""Independent implementation of the skills-lock.json v2 computedHash.

Written from the README "Lock File Content Hash" section only (not by porting the
JavaScript). Usage:
    skillhash.py <skill_dir> [--list]
Prints the lowercase hex SHA-256. With --list, prints one line per hashed file
(path, byte length after CRLF normalisation) and the excluded/skipped entries to stderr.
"""
import hashlib
import os
import sys

EXCLUDE_FILE_NAMES = {"metadata.json"}
EXCLUDE_DIR_NAMES = {".git", "__pycache__", "__pypackages__"}


def collect(skill_dir, notes):
    root = os.path.realpath(skill_dir)
    files = []  # (relpath, bytes)

    def walk(directory, prefix, ancestors):
        real_dir = os.path.realpath(directory)
        if real_dir in ancestors:
            notes.append(f"skip (loop)      {prefix or '.'}")
            return
        branch = ancestors | {real_dir}
        with os.scandir(directory) as it:
            entries = sorted(it, key=lambda e: e.name)
        for entry in entries:
            name = entry.name
            is_link = entry.is_symlink()
            is_dir = entry.is_dir(follow_symlinks=False)
            if name in EXCLUDE_FILE_NAMES or (is_dir and name in EXCLUDE_DIR_NAMES):
                notes.append(f"skip (excluded)  {prefix}{name}")
                continue
            full = os.path.join(directory, name)
            rel = prefix + name
            if is_link:
                try:
                    target = os.path.realpath(full, strict=True)
                except OSError:
                    notes.append(f"skip (broken)    {rel}")
                    continue
                if not (target == root or target.startswith(root + os.sep)):
                    notes.append(f"skip (outside)   {rel}")
                    continue
                if os.path.isdir(target):
                    if name in EXCLUDE_DIR_NAMES:
                        notes.append(f"skip (excluded)  {rel}")
                        continue
                    walk(full, rel + "/", branch)
                    continue
                # symlink to file: counts as the file it points to, under the link's own path
                with open(target, "rb") as fh:
                    files.append((rel, fh.read()))
                notes.append(f"follow symlink  {rel}")
                continue
            if is_dir:
                walk(full, rel + "/", branch)
            elif entry.is_file(follow_symlinks=False):
                with open(full, "rb") as fh:
                    files.append((rel, fh.read()))
            else:
                notes.append(f"skip (special)   {rel}")

    walk(skill_dir, "", frozenset())
    return files


def normalise(content):
    if b"\x00" in content:  # binary: untouched
        return content
    return content.replace(b"\r\n", b"\n")


def compute(skill_dir, notes=None):
    notes = notes if notes is not None else []
    entries = [(rel.replace("\\", "/").encode("utf-8"), normalise(data)) for rel, data in collect(skill_dir, notes)]
    entries.sort(key=lambda e: e[0])  # byte-wise, not locale-aware
    h = hashlib.sha256()
    for path, content in entries:
        h.update(path)
        h.update(b"\x00")
        h.update(str(len(content)).encode("ascii"))
        h.update(b"\x00")
        h.update(content)
    return h.hexdigest(), [(p.decode("utf-8"), len(c)) for p, c in entries]


if __name__ == "__main__":
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    notes = []
    digest, listing = compute(args[0], notes)
    print(digest)
    if "--list" in sys.argv:
        for path, n in listing:
            print(f"  {n:>8}  {path}", file=sys.stderr)
        for note in notes:
            print(f"  {note}", file=sys.stderr)
