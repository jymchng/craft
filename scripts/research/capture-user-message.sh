#!/usr/bin/env bash
# Captures how Claude Code renders user messages in its transcript, with the
# raw SGR escape codes, for the craft TUI parity work.
#
# Run by the owner (agents are not allowed to launch Claude Code with a
# separate config directory). Everything is isolated:
#   - its own config dir, sandbox repo and tmux socket under $BASE;
#   - the environment is rebuilt from scratch (`env -i`), so no CLAUDE*
#     variable of the calling harness leaks in;
#   - no permission-skipping flag; the probes are text-only prompts.
# Output: docs/tui/research-captures/97-user-message-band.{ansi,txt}
set -euo pipefail

REPO=$(cd "$(dirname "$0")/../.." && pwd)
BASE=${BASE:-$HOME/.cache/craft-ux-usermsg}
CFG=$BASE/claude-config
SANDBOX=$BASE/sandbox
SOCK=$BASE/tmux.sock
OUT=$REPO/docs/tui/research-captures/97-user-message-band
CLAUDE=${CLAUDE:-$(command -v claude)}
COLS=100
ROWS=30

mkdir -p "$CFG" "$SANDBOX"
if [ ! -d "$SANDBOX/.git" ]; then
  git -C "$SANDBOX" init -q
  echo "# sandbox" >"$SANDBOX/README.md"
  git -C "$SANDBOX" add README.md
  git -C "$SANDBOX" -c user.name=probe -c user.email=probe@example.invalid commit -qm init
fi
# Skip onboarding and the folder trust dialog for the sandbox only.
cat >"$CFG/.claude.json" <<EOF
{"hasCompletedOnboarding": true, "theme": "dark",
 "projects": {"$SANDBOX": {"hasTrustDialogAccepted": true, "hasCompletedProjectOnboarding": true}}}
EOF

t() { tmux -S "$SOCK" "$@"; }
pane() { t capture-pane -p -t probe; }
wait_for() { # pattern timeout
  local i
  for ((i = 0; i < $2; i++)); do
    pane | grep -qE "$1" && return 0
    sleep 1
  done
  echo "timed out waiting for: $1" >&2
  pane >&2
  return 1
}
cleanup() { t kill-server 2>/dev/null || true; }
trap cleanup EXIT

t kill-server 2>/dev/null || true
env -i HOME="$HOME" PATH="$PATH" USER="${USER:-}" LANG=en_US.UTF-8 \
  TERM=xterm-256color COLORTERM=truecolor \
  CLAUDE_CONFIG_DIR="$CFG" \
  ANTHROPIC_BASE_URL=http://127.0.0.1:18765 \
  ANTHROPIC_AUTH_TOKEN=unused \
  ANTHROPIC_SMALL_FAST_MODEL=gpt-6-luna \
  CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 \
  CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK=1 \
  CLAUDE_CODE_TMPDIR="$BASE/tmp" \
  tmux -S "$SOCK" new-session -d -s probe -x "$COLS" -y "$ROWS" \
  -c "$SANDBOX" "mkdir -p '$BASE/tmp'; exec '$CLAUDE' --model gpt-6-luna"

wait_for 'for shortcuts|^❯|^>' 60

# Probe 1: a short message with inline code.
t send-keys -t probe -l 'craft-ux-probe: reply with only the word OK. Here is `inline code`.'
t send-keys -t probe Enter
wait_for '● *OK' 120

# Probe 2: a message long enough to wrap, to see the band width and indent.
t send-keys -t probe -l "craft-ux-probe: reply with only the word DONE. $(printf 'wrap%.0s ' {1..40})end."
t send-keys -t probe Enter
wait_for '● *DONE' 120
sleep 1

t capture-pane -e -p -t probe >"$OUT.ansi"
pane >"$OUT.txt"
t send-keys -t probe C-c
sleep 0.5
t send-keys -t probe C-c
echo "Wrote $OUT.ansi and $OUT.txt"
