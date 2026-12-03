#!/bin/bash
# Isolated Claude Code launch for the daemon-directory study.
# usage: launch.sh <tmux-session> [KEY=VAL ...] -- [claude args...]
# Everything lives under $R: own config dir, own HOME, own tmux socket, env -i.
R=$HOME/.cache/craft-ux-daemondir
name=$1; shift
envs=()
while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do envs+=("$1"); shift; done
[ "$1" = "--" ] && shift
tmux -S "$R/tmux.sock" new-session -d -s "$name" -x 200 -y 50 -c "$R/sandbox-repo" \
  env -i PATH=/usr/bin:/bin:/home/ai-slave/.local/bin HOME="$R/home" TERM=xterm-256color LANG=C.UTF-8 \
  CLAUDE_CONFIG_DIR="$R/claude-config" \
  ANTHROPIC_BASE_URL=http://127.0.0.1:18765 ANTHROPIC_AUTH_TOKEN=unused \
  CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 \
  "${envs[@]}" \
  /home/ai-slave/.local/bin/claude --model claude-sonnet-5 "$@"
