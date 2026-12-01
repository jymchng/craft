#!/usr/bin/env python3
"""Negative tests: every deliberately wrong variant of the algorithm must NOT reproduce the CLI's hash.
Usage: python3 -I variants.py <fixture_dir> <expected_hash>"""
import hashlib
import os
import sys

root_dir, expected = sys.argv[1], sys.argv[2]
EXC_F = {"metadata.json"}
EXC_D = {".git", "__pycache__", "__pypackages__"}


def collect(opts):
    root = os.path.realpath(root_dir)
    out = []

    def walk(d, prefix, anc):
        rd = os.path.realpath(d)
        if rd in anc:
            return
        br = anc | {rd}
        for e in sorted(os.scandir(d), key=lambda x: x.name):
            n = e.name
            isd = e.is_dir(follow_symlinks=False)
            if (n in EXC_F and not opts.get("keep_metadata")) or (isd and n in EXC_D):
                continue
            if opts.get("drop_node_modules") and n == "node_modules":
                continue
            full, rel = os.path.join(d, n), prefix + n
            if e.is_symlink():
                if opts.get("skip_symlinks"):
                    continue
                try:
                    t = os.path.realpath(full, strict=True)
                except OSError:
                    continue
                if not (t == root or t.startswith(root + os.sep)) and not opts.get("follow_outside"):
                    continue
                if os.path.isdir(t):
                    walk(full, rel + "/", br)
                else:
                    out.append((rel, open(t, "rb").read()))
            elif isd:
                walk(full, rel + "/", br)
            elif e.is_file(follow_symlinks=False):
                out.append((rel, open(full, "rb").read()))

    walk(root_dir, "", frozenset())
    return out


def h(opts):
    ents = []
    for rel, data in collect(opts):
        if opts.get("no_crlf"):
            pass
        elif opts.get("crlf_even_binary") or b"\x00" not in data:
            data = data.replace(b"\r\n", b"\n")
        if opts.get("lone_cr"):
            data = data.replace(b"\r", b"\n") if b"\x00" not in data else data
        ents.append((rel.encode(), data))
    if opts.get("casefold_sort"):
        ents.sort(key=lambda e: e[0].decode().casefold())
    elif opts.get("len_before_path_sort"):
        ents.sort(key=lambda e: (len(e[0]), e[0]))
    else:
        ents.sort(key=lambda e: e[0])
    s = hashlib.sha256()
    for p, c in ents:
        s.update(p)
        s.update(b"\0")
        s.update((str(len(c)) if not opts.get("no_len") else "").encode())
        s.update(b"\0")
        s.update(c)
    return s.hexdigest()


cases = [
    ("reference algorithm (README)", {}),
    ("no CRLF normalisation", {"no_crlf": True}),
    ("normalise CRLF in binary (NUL) files too", {"crlf_even_binary": True}),
    ("also turn lone CR into LF", {"lone_cr": True}),
    ("locale-ish (case-folded) sort", {"casefold_sort": True}),
    ("sort by length then path", {"len_before_path_sort": True}),
    ("omit the length field", {"no_len": True}),
    ("also exclude node_modules (v1 behaviour)", {"drop_node_modules": True}),
    ("do not follow symlinks", {"skip_symlinks": True}),
    ("follow symlinks that point outside the skill", {"follow_outside": True}),
    ("do not exclude metadata.json", {"keep_metadata": True}),
]
for name, opts in cases:
    d = h(opts)
    tag = "== CLI hash" if d == expected else "differs   "
    print(f"{tag}  {d[:16]}  {name}")
