#!/usr/bin/env bash
# Driver for the dedicated research tmux server. Usage:
#   t.sh start                 start server (CLAUDE* scrubbed), window "main" 120x40 in sandbox
#   t.sh type <target> <text>  send literal text
#   t.sh key <target> <keys..> send named keys
#   t.sh cap <target> [n]      print last n non-empty-trimmed lines of the pane (default 45)
#   t.sh capall <target> <file> save full visible pane to file
#   t.sh kill                  kill the research server
set -u
S="craft-tuires-cc"
SB="/root/.cache/craft-tui-research/sandbox-cc"
cmd="$1"; shift
case "$cmd" in
  start)
    unset_args=()
    while IFS= read -r v; do unset_args+=("-u" "$v"); done < <(env | grep -E '^(CLAUDE|ANTHROPIC)' | cut -d= -f1)
    env "${unset_args[@]}" -u TMUX -u TMUX_PANE tmux -L "$S" new-session -d -s main -n main -x 120 -y 40 -c "$SB"
    tmux -L "$S" set-option -g history-limit 20000
    tmux -L "$S" list-sessions
    ;;
  neww)
    tmux -L "$S" new-window -d -t main -n "$1" -c "$SB"
    ;;
  type)
    t="$1"; shift
    tmux -L "$S" send-keys -t "$t" -l "$*"
    ;;
  key)
    t="$1"; shift
    tmux -L "$S" send-keys -t "$t" "$@"
    ;;
  cap)
    t="$1"; n="${2:-45}"
    tmux -L "$S" capture-pane -p -J -t "$t" | sed -e 's/[[:space:]]*$//' | cat -s | tail -n "$n" | cut -c1-"${3:-150}"
    ;;
  caph)
    # capture with history: t.sh caph target start_line(-N) n
    t="$1"
    tmux -L "$S" capture-pane -p -J -S "$2" -t "$t" | sed -e 's/[[:space:]]*$//' | cat -s | tail -n "${3:-80}" | cut -c1-150
    ;;
  capall)
    t="$1"
    tmux -L "$S" capture-pane -p -J -t "$t" | sed -e 's/[[:space:]]*$//' > "$2"
    wc -l "$2"
    ;;
  capansi)
    t="$1"
    tmux -L "$S" capture-pane -e -p -J -t "$t" > "$2"
    wc -c "$2"
    ;;
  fmt)
    t="$1"; shift
    tmux -L "$S" display-message -p -t "$t" "$*"
    ;;
  raw)
    tmux -L "$S" "$@"
    ;;
  kill)
    tmux -L "$S" kill-server
    ;;
esac
