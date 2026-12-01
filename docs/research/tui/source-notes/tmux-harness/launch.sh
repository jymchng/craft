#!/usr/bin/env bash
# Types the mandated launch command (six variables + --model) into a pane, with optional extra
# documented flags appended, and optional extra leading env assignments (recorded in the journal).
# usage: launch.sh <target> [extra flags...]      (env PRE="VAR=1" for a leading assignment)
t="$1"; shift
PRE="${PRE:-}"
CMD="${PRE:+$PRE }ANTHROPIC_BASE_URL=http://127.0.0.1:18765 ANTHROPIC_AUTH_TOKEN=unused ANTHROPIC_SMALL_FAST_MODEL=gpt-6-luna CLAUDE_CODE_AUTO_COMPACT_WINDOW=1050000 CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK=1 claude --model gpt-6-luna${*:+ $*}"
tmux -L craft-tuires-cc send-keys -t "$t" -l "$CMD"
tmux -L craft-tuires-cc send-keys -t "$t" Enter
echo "launched: $CMD"
