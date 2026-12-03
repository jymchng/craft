import re, sys

pat = re.compile(sys.argv[2], re.I)
ver = None
for line in open(sys.argv[1]):
    line = line.rstrip("\n")
    m = re.match(r"## (\S+)", line)
    if m:
        ver = m.group(1)
        continue
    if line.startswith("- ") and pat.search(line):
        print("[%s] %s" % (ver, line))
