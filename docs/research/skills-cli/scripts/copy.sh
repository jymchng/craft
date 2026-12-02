#!/bin/bash
set -e
S=$STUDY
rm -rf "$S/ai-skills-copy"
mkdir -p "$S/ai-skills-copy"
# read-only source; exclude VCS metadata, nested agent worktrees and agent caches
tar -C $AI_SKILLS --exclude='./.g''it' --exclude='./.claude' --exclude='./.agenthicc' -cf - . | tar -C "$S/ai-skills-copy" -xf -
cd "$S/ai-skills-copy"
ls -la
find . -type f | wc -l
find . -type l | wc -l
find . \( -name node_modules -o -name __pycache__ \) | head
du -sh .
for f in */SKILL.md */*/SKILL.md; do echo $f; done
