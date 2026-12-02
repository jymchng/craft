#!/usr/bin/env python3
"""Build a synthetic skill that exercises the hash edge cases. Usage: make_fixture.py <outdir>"""
import os
import shutil
import sys

out = sys.argv[1]
shutil.rmtree(out, ignore_errors=True)
os.makedirs(out)
outside = out + "-outside-target.txt"
open(outside, "w").write("outside the skill folder\n")


def w(rel, data, mode=None):
    p = os.path.join(out, rel)
    os.makedirs(os.path.dirname(p), exist_ok=True)
    with open(p, "wb") as fh:
        fh.write(data if isinstance(data, bytes) else data.encode("utf-8"))
    if mode:
        os.chmod(p, mode)


w("SKILL.md", "---\nname: edge-fixture\ndescription: Synthetic skill used only to test hash edge cases.\n---\n# Edge fixture\nbody\n")
# line endings
w("crlf.txt", b"one\r\ntwo\r\nthree\r\n")
w("lone-cr.txt", b"one\rtwo\rthree\r")
w("mixed.txt", b"a\r\nb\nc\r\n\r\nd\r")
w("binary-nul.bin", b"\x00\x01\r\n\x02\r\n\xff")           # has NUL: untouched
w("binary-nonul.bin", b"\x89PNG\r\n\x1a\n\x01\x02\r\n")    # no NUL: CRLF rewritten for hashing
w("empty.txt", b"")
w("exec.sh", "#!/bin/sh\necho hi\n", 0o755)
w("latin1.txt", b"caf\xe9\r\nna\xefve\r\n")                  # invalid UTF-8 content, no NUL
# excluded names
w("metadata.json", "{}\n")
w("sub/metadata.json", "{}\n")
w("metadata.json.d/x.txt", "kept: only exact 'metadata.json' is excluded\n")
w("__pycache__/x.pyc", b"\x00pyc")
w("pkg/__pycache__/y.pyc", b"\x00pyc")
w("__pypackages__/z.txt", "excluded dir\n")
w("nested/.git/config", "[core]\n")                         # excluded dir
w("vcs-file/.git", "a FILE named .git is not excluded\n")
w("node_modules/dep/index.js", "// node_modules is NOT excluded in v2\n")
w(".hidden", "dotfile kept\n")
# ordering: bytewise vs locale
for name in ["a/b.txt", "a-b.txt", "a.b.txt", "a_b.txt", "B.txt", "Z.txt", "a.txt", "z.txt", "a b.txt", "é.txt", "日本.md", "10.txt", "9.txt"]:
    w(name, f"ordering sample {name}\n")
# symlinks
os.symlink("SKILL.md", os.path.join(out, "link-file.md"))         # inside, file
os.makedirs(os.path.join(out, "realdir"))
w("realdir/inner.txt", "inner\n")
os.symlink("realdir", os.path.join(out, "link-dir"))              # inside, dir
os.symlink(outside, os.path.join(out, "link-outside.txt"))        # outside root
os.symlink("does-not-exist", os.path.join(out, "link-broken"))    # broken
os.symlink(".", os.path.join(out, "link-loop"))                   # points at the skill root itself
os.symlink("__pycache__", os.path.join(out, "link-to-pycache"))   # link NAME not excluded, target dir excluded by name
print("fixture built at", out)
