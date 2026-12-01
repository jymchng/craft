#!/usr/bin/env bash
# sv.sh <target> <name> [lines] : save sanitised pane capture into the worktree captures dir
T="$1"; N="$2"; L="${3:-45}"
DST=/root/rust_projects/craft/.claude/worktrees/agent-a26517976c9e10ba6/docs/research/tui/captures/claude-code
tmux -L craft-tuires-cc capture-pane -p -J -t "$T" | sed -e 's/[[:space:]]*$//' | cat -s | tail -n "$L" \
 | grep -v -E 'root@|ANTHROPIC_|▐▛|▝▜|▝▝|^tmux-256color' \
 | sed -e 's#/root/.cache/craft-tui-research/sandbox-cc#<sandbox>#g' -e 's#/root/#~/#g' \
 | sed -E 's/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/<session-id>/g' \
 | sed -e 's/← [0-9]* agents\?/← N agents/' | cat -s > "$DST/$N.txt"
wc -l "$DST/$N.txt"
