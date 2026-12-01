#!/usr/bin/env python3
"""Structure-only survey of the skills (no content is printed except field names and shapes)."""
import json
import os
import re
import sys

try:
    import yaml
except ImportError:
    yaml = None

root = sys.argv[1]
skills = {
    "project-website": "project-website",
    "python-project": "python-project",
    "typescript-application": "typescript-application",
    "vulnerabilities-scan": "vulnerabilities-scan",
    "webapp-project": "webapp-project",
    "std": "github-workflows/std",
}
FM = re.compile(r"^﻿?---\r?\n(.*?)\r?\n---\r?\n?(.*)$", re.S)

def shape(v):
    if isinstance(v, str):
        return f"string({len(v)} chars, {len(v.encode())} bytes, {v.count(chr(10))+1} line(s))"
    if isinstance(v, bool):
        return "bool"
    if isinstance(v, (int, float)):
        return type(v).__name__
    if isinstance(v, list):
        return f"list[{len(v)}] of " + ",".join(sorted({type(x).__name__ for x in v}))
    if isinstance(v, dict):
        return "map{" + ",".join(f"{k}:{type(x).__name__}" for k, x in v.items()) + "}"
    return type(v).__name__

print("yaml available:", bool(yaml))
for name, rel in skills.items():
    d = os.path.join(root, rel)
    raw = open(os.path.join(d, "SKILL.md"), "rb").read()
    text = raw.decode("utf-8")
    m = FM.match(text)
    print(f"\n== {name}  (dir {rel})")
    print(f"   SKILL.md: {len(raw)} bytes, CRLF={b'\\r\\n' in raw}, BOM={raw.startswith(b'\\xef\\xbb\\xbf')}")
    if not m:
        print("   NO FRONTMATTER")
        continue
    fm_text, body = m.group(1), m.group(2)
    data = yaml.safe_load(fm_text) if yaml else None
    print(f"   frontmatter: {len(fm_text.encode())} bytes, {fm_text.count(chr(10))+1} lines")
    if data is not None:
        for k, v in data.items():
            print(f"   field {k!r}: {shape(v)}")
        print("   name == dir name:", data.get("name") == os.path.basename(d), "| name matches ^[a-z0-9-]+$:", bool(re.fullmatch(r'[a-z0-9-]+', str(data.get('name', '')))), "| name len:", len(str(data.get("name",""))))
        print("   description > 1024 chars:", len(str(data.get("description",""))) > 1024)
    print(f"   body: {len(body.encode())} bytes, {body.count(chr(10))} lines, headings(h1/h2/h3): "
          f"{len(re.findall(r'(?m)^# ', body))}/{len(re.findall(r'(?m)^## ', body))}/{len(re.findall(r'(?m)^### ', body))}")
    # relative references to sibling files from the body
    refs = set(re.findall(r"\]\(((?:references|scripts|templates|template|assets|tests)/[^)#\s]+)", body))
    print(f"   body links into sub-dirs: {len(refs)}")
    # inventory
    top = sorted(os.listdir(d))
    dirs = [t for t in top if os.path.isdir(os.path.join(d, t))]
    files = [t for t in top if os.path.isfile(os.path.join(d, t))]
    print("   top-level dirs :", dirs)
    print("   top-level files:", files)
    tot = 0; n = 0; execs = 0; links = 0; ext = {}; nul = 0; crlf = 0
    for dp, dn, fn in os.walk(d):
        dn[:] = [x for x in dn if x not in (".git", "__pycache__", "__pypackages__")]
        for f in fn:
            p = os.path.join(dp, f)
            if os.path.islink(p):
                links += 1
            n += 1
            st = os.stat(p)
            tot += st.st_size
            execs += bool(st.st_mode & 0o111)
            e = os.path.splitext(f)[1].lower() or "(none)"
            ext[e] = ext.get(e, 0) + 1
            b = open(p, "rb").read()
            nul += b"\x00" in b
            crlf += (b"\x00" not in b) and (b"\r\n" in b)
    print(f"   files (hashable): {n}, bytes: {tot}, executable-bit files: {execs}, symlinks: {links}, files with NUL: {nul}, text files with CRLF: {crlf}")
    print("   extensions:", dict(sorted(ext.items(), key=lambda kv: -kv[1])[:8]))
    for sub in ("references", "scripts", "templates", "template", "assets", "tests"):
        sp = os.path.join(d, sub)
        if os.path.isdir(sp):
            c = sum(len(fs) for _, _, fs in os.walk(sp))
            print(f"   {sub}/: {c} files")
    for aux in ("llms.txt", "llms-full.txt", "AGENTS.md", "CLAUDE.md", "README.md", "LICENSE", "CHANGELOG.md"):
        if os.path.exists(os.path.join(d, aux)):
            print(f"   has {aux} ({os.path.getsize(os.path.join(d, aux))} bytes)")
