#!/usr/bin/env python3
"""Recompute computedHash for every skill in a lock and compare.
Usage: python3 -I verify_lock.py <lock.json> <skills_dir> [<skills_dir2> ...]
Each skill dir is looked up as <skills_dir>/<name>. Prints one line per (skill, dir)."""
import importlib.util
import json
import os
import sys

here = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("skillhash", os.path.join(here, "skillhash.py"))
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)

lock = json.load(open(sys.argv[1]))
bad = 0
for name, entry in sorted(lock["skills"].items()):
    for d in sys.argv[2:]:
        p = os.path.join(d, name)
        if not os.path.isdir(p):
            print(f"{name:26} {d}: (absent)")
            continue
        digest, files = mod.compute(p)
        want = entry.get("computedHash") or entry.get("skillFolderHash")
        ok = digest == want
        bad += not ok
        print(f"{name:26} {'MATCH' if ok else 'MISMATCH'}  files={len(files):4} own={digest[:16]} lock={str(want)[:16]}  [{d}]")
sys.exit(1 if bad else 0)
