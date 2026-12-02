#!/usr/bin/env bash
# p.sh <target> <text...> : type text literally, then Enter
t="$1"; shift
tmux -L craft-tuires-cc send-keys -t "$t" -l "$*"
sleep 0.5
tmux -L craft-tuires-cc send-keys -t "$t" Enter
