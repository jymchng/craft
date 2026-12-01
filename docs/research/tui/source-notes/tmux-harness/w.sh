#!/usr/bin/env bash
# w.sh <target> <max_seconds> [lines] [width]
# Waits until the Claude Code pane no longer shows a running turn ("esc to interrupt"),
# i.e. it is idle or showing a dialog, then prints the last lines.
T="$1"; MAX="${2:-60}"; N="${3:-30}"; W="${4:-150}"
S=craft-tuires-cc
end=$(( $(date +%s) + MAX ))
sleep 2
while [ "$(date +%s)" -lt "$end" ]; do
  if ! tmux -L $S capture-pane -p -t "$T" | grep -q 'esc to interrupt'; then break; fi
  sleep 2
done
tmux -L $S capture-pane -p -J -t "$T" | sed -e 's/[[:space:]]*$//' | cat -s | tail -n "$N" | cut -c1-"$W"
