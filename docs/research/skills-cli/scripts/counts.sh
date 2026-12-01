#!/bin/bash
S=$STUDY
cd "$S" || exit 1
for d in project/.agents/skills/*; do
  n=$(basename "$d")
  if [ -d "ai-skills-copy/$n" ]; then src="ai-skills-copy/$n"; else src="ai-skills-copy/github-workflows/$n"; fi
  echo "$n: installed files=$(find "$d" -type f | wc -l) links=$(find "$d" -type l | wc -l) | source files=$(find "$src" -type f | wc -l) | pycache dirs in install=$(find "$d" -name __pycache__ | wc -l) in source=$(find "$src" -name __pycache__ | wc -l)"
done
stat -c '%A %n' project/.agents/skills/std/scripts/* | head -3
stat -c '%A %n' ai-skills-copy/github-workflows/std/scripts/* | head -3
