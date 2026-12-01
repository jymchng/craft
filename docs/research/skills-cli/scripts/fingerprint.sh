#!/bin/bash
# Read-only fingerprint of the paths that must stay untouched.
for p in $AI_SKILLS /root/.agents /root/.config/agents /root/.claude /root/.codex /root/.config/opencode; do
  echo "== $p"
  stat -c '%y' "$p" 2>&1
done
echo
echo "ai-skills tree (path, mtime, size, type) sha256 + count:"
find $AI_SKILLS -printf '%p %T@ %s %y\n' | sort | sha256sum
find $AI_SKILLS | wc -l
echo "~/.agents tree sha256:"
find /root/.agents -printf '%p %T@ %s\n' 2>/dev/null | sort | sha256sum
echo "~/.config/agents exists?"
ls -d /root/.config/agents 2>&1
