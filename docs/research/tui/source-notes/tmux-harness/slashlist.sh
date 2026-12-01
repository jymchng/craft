#!/usr/bin/env bash
# Pages through the "/" suggestion list of the Claude Code pane and collects every row.
T="${1:-main:main}"; PAGES="${2:-14}"; OUT="${3:-/tmp/cc-tools/snap/slash-list-raw.txt}"
S=craft-tuires-cc
: > "$OUT"
tmux -L $S send-keys -t "$T" -l "/"
sleep 1.5
for p in $(seq 1 "$PAGES"); do
  tmux -L $S capture-pane -p -J -t "$T" | grep -E '^\s*(❯ )?/[a-zA-Z]' >> "$OUT"
  for i in $(seq 1 17); do tmux -L $S send-keys -t "$T" Down; done
  sleep 0.8
done
tmux -L $S capture-pane -p -J -t "$T" | grep -E '^\s*(❯ )?/[a-zA-Z]' >> "$OUT"
tmux -L $S send-keys -t "$T" Escape
sleep 0.3
tmux -L $S send-keys -t "$T" C-u
sed -e 's/^\s*❯ //' -e 's/^\s*//' "$OUT" | awk '{k=$1} !seen[k]++' > "${OUT%.txt}-uniq.txt"
wc -l "${OUT%.txt}-uniq.txt"
