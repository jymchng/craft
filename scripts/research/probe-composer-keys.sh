#!/usr/bin/env bash
# Probes for the cells of docs/research/tui/claude-code-composer-keys.md that
# documentation and the changelog leave open: Up/Down in the composer with and
# without queued messages, history recall, Esc, send-now and Ctrl+R.
#
# OWNER-RUN ONLY. Agents must not run it (lessons-learned section 4: no agent
# launches Claude Code with another config directory, or attaches to a live
# session). Everything here is isolated:
#   - its own config dir, sandbox repo, tmux socket and tmp dir under $BASE;
#   - the environment is rebuilt from scratch (`env -i`), so no CLAUDE* variable
#     of the calling harness leaks in;
#   - Bash is pre-approved only for `sleep ...` inside the sandbox config, so a
#     permission prompt never hides the composer;
#   - prompts are prefixed `craft-ux-probe:`; nothing outside $BASE is written
#     except the captures under docs/tui/research-captures/composer-keys/.
#
# Usage:
#   scripts/research/probe-composer-keys.sh [stage ...]
# Stages (default: all except vim): history multiline queue esc search vim
#   history    H1-H5   History n/m rule, draft restore, edit of a recalled entry,
#                      oldest entry, recalled slash command, Ctrl+C draft recovery
#   multiline  M1-M4   Up/Down inside a multi-line and a wrapped draft, goal
#                      column, Ctrl+P/Ctrl+N, Down at the last row, Alt+Up
#   queue      Q1-Q6   Up with queued messages, with a draft, cursor after take
#                      back, Down, history file and transcript records
#   esc        E1-E4   Esc with queued messages (and a draft), Ctrl+X Ctrl+S,
#                      turn end with several queued messages, Esc Esc with text
#   search     S1-S3   Ctrl+R: Up/Down, Enter, Tab, Esc, Ctrl+C
#   vim        V1-V3   (needs editorMode vim; run on its own) j/k and arrows
#
# Output: docs/tui/research-captures/composer-keys/<probe>.txt  (pane text, with
# the cursor column,row after every step) and <probe>.jsonl (the queue records
# of the transcript and the prompt history, for the queue probes).
set -euo pipefail

REPO=$(cd "$(dirname "$0")/../.." && pwd)
BASE=${BASE:-$HOME/.cache/craft-ux-composer-keys}
CFG=$BASE/claude-config
SANDBOX=$BASE/sandbox
SOCK=$BASE/tmux.sock
OUT=$REPO/docs/tui/research-captures/composer-keys
CLAUDE=${CLAUDE:-$(command -v claude)}
COLS=${COLS:-100}
ROWS=${ROWS:-34}
GATEWAY=${GATEWAY:-http://127.0.0.1:18765}
MODEL=${MODEL:-gpt-6-luna}
STAGES=("$@")
[ ${#STAGES[@]} -gt 0 ] || STAGES=(history multiline queue esc search)

mkdir -p "$CFG" "$SANDBOX" "$OUT" "$BASE/tmp"
if [ ! -d "$SANDBOX/.git" ]; then
  git -C "$SANDBOX" init -q
  echo "# sandbox" >"$SANDBOX/README.md"
  git -C "$SANDBOX" add README.md
  git -C "$SANDBOX" -c user.name=probe -c user.email=probe@example.invalid commit -qm init
fi
cat >"$CFG/.claude.json" <<EOF
{"hasCompletedOnboarding": true, "theme": "dark",
 "projects": {"$SANDBOX": {"hasTrustDialogAccepted": true, "hasCompletedProjectOnboarding": true}}}
EOF

# $1 = editor mode (normal|vim). Only `sleep` is pre-approved.
write_settings() {
  local mode=${1:-normal}
  cat >"$CFG/settings.json" <<EOF
{"permissions": {"allow": ["Bash(sleep *)"]}$([ "$mode" = vim ] && printf ', "editorMode": "vim"')}
EOF
}

t() { tmux -S "$SOCK" "$@"; }
pane() { t capture-pane -p -t probe; }
cursor() { t display-message -p -t probe '#{cursor_x},#{cursor_y}'; }
cleanup() { t kill-server 2>/dev/null || true; }
trap cleanup EXIT

wait_for() { # pattern timeout_seconds
  local i
  for ((i = 0; i < $2; i++)); do
    pane | grep -qE "$1" && return 0
    sleep 1
  done
  echo "timed out waiting for: $1" >&2
  pane >&2
  return 1
}
wait_idle() { # no running turn: the footer no longer says "esc to interrupt"
  local i
  sleep 2
  for ((i = 0; i < ${1:-90}; i++)); do
    pane | grep -q 'esc to interrupt' || return 0
    sleep 1
  done
  return 1
}

start() { # $1 = editor mode
  t kill-server 2>/dev/null || true
  write_settings "${1:-normal}"
  env -i HOME="$HOME" PATH="$PATH" USER="${USER:-}" LANG=en_US.UTF-8 \
    TERM=xterm-256color COLORTERM=truecolor \
    CLAUDE_CONFIG_DIR="$CFG" \
    ANTHROPIC_BASE_URL="$GATEWAY" \
    ANTHROPIC_AUTH_TOKEN=unused \
    ANTHROPIC_SMALL_FAST_MODEL="$MODEL" \
    CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 \
    CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK=1 \
    CLAUDE_CODE_TMPDIR="$BASE/tmp" \
    tmux -S "$SOCK" new-session -d -s probe -x "$COLS" -y "$ROWS" \
    -c "$SANDBOX" "exec '$CLAUDE' --model $MODEL"
  wait_for 'for shortcuts|^❯|^>' 60
}
stop() { t send-keys -t probe C-c; sleep 0.3; t send-keys -t probe C-c; sleep 0.5; t kill-server 2>/dev/null || true; }

key() { t send-keys -t probe "$@"; sleep 0.4; }
typ() { t send-keys -t probe -l "$*"; sleep 0.3; }
submit() { typ "$*"; key Enter; }
# Types a probe prompt and waits for the reply to finish.
send_prompt() { submit "craft-ux-probe: reply with only the word $1."; wait_for "● *$1" 120; wait_idle; }
# A turn that stays busy for ~40 s without a permission prompt.
busy_turn() { submit "craft-ux-probe: run the shell command sleep 40 and then reply with only the word FINISHED."; wait_for 'esc to interrupt' 60; sleep 3; }

snap() { # probe-id label
  { printf '### %s   cursor(x,y)=%s\n' "$2" "$(cursor)"; pane; printf '\n'; } >>"$OUT/$1.txt"
}
begin() { : >"$OUT/$1.txt"; printf '# %s\n# expect: %s\n\n' "$1" "$2" >>"$OUT/$1.txt"; }
dump_records() { # probe-id: queue records of the transcript and the prompt history
  {
    grep -h '"queue-operation"' "$CFG"/projects/*/*.jsonl 2>/dev/null || true
    echo '--- history.jsonl'
    cat "$CFG/history.jsonl" 2>/dev/null || true
  } >"$OUT/$1.jsonl"
}

# ----------------------------------------------------------------------------
stage_history() {
  start normal
  send_prompt ALPHA; send_prompt BRAVO; send_prompt CHARLIE

  # H1: the History n/m rule. Observed once as `History 26/26` after the first
  # Up on an empty composer.
  begin H1-history-rule 'rule shows History 3/3, 2/3, 1/3 on Up; what Up does at 1/3; the rule on Down and at the draft'
  key Up; snap H1-history-rule 'Up (1)'
  key Up; snap H1-history-rule 'Up (2)'
  key Up; snap H1-history-rule 'Up (3)'
  key Up; snap H1-history-rule 'Up (4, past the oldest entry of this project)'
  key Down; snap H1-history-rule 'Down (1)'
  key Down; key Down; snap H1-history-rule 'Down (3, at the newest entry)'
  key Down; snap H1-history-rule 'Down (4, past the newest: is the rule gone?)'

  # H2: the draft survives a round trip; where the cursor lands.
  begin H2-draft-restore 'Up shows CHARLIE prompt, Down restores the typed draft; cursor column after each step'
  typ 'my unsent draft'; snap H2-draft-restore 'typed draft'
  key Up; snap H2-draft-restore 'Up: newest history entry (cursor at start or end?)'
  key Down; snap H2-draft-restore 'Down: draft back (cursor at start or end?)'
  key C-u; key C-u

  # H3: edit a recalled entry, move on and come back (changelog 2.1.149).
  begin H3-edit-recalled 'the edit stays attached to the entry: Up, type X, Up, Down shows the edited entry'
  key Up; typ ' EDITED'; snap H3-edit-recalled 'recalled newest entry + " EDITED"'
  key Up; snap H3-edit-recalled 'Up to the older entry'
  key Down; snap H3-edit-recalled 'Down: is the edit still there?'
  key Down; snap H3-edit-recalled 'Down: back at the empty draft?'

  # H4: a recalled slash command must not trap Up in the command menu
  # (changelog 2.1.268, 2.1.300 [VSCode]).
  begin H4-recalled-slash 'recalled /help shows no menu until edited; one more Up goes to the next older prompt'
  submit '/help'; sleep 1; key Escape
  key Up; snap H4-recalled-slash 'Up: recalled /help (menu open or not?)'
  key Up; snap H4-recalled-slash 'Up again: older entry, or a menu row?'
  key C-u

  # H5: Ctrl+C clears a draft; Up brings it back (docs: ten cleared drafts per session).
  begin H5-ctrlc-draft 'Up on the empty prompt restores the cleared draft with the cursor at the end; after a send it is one Up away'
  typ 'a draft to clear'; key C-c; snap H5-ctrlc-draft 'after Ctrl+C'
  key Up; snap H5-ctrlc-draft 'Up: draft restored (History n/m rule?)'
  key C-c
  send_prompt DELTA
  key Up; snap H5-ctrlc-draft 'after sending DELTA: Up (draft or DELTA first?)'
  key Up; snap H5-ctrlc-draft 'Up again'
  stop
}

stage_multiline() {
  start normal
  send_prompt ALPHA

  # M1: Up and Down inside a three-line draft; the cursor starts at the end.
  begin M1-multiline-cursor 'Up moves row by row keeping the column; on the first row Up goes straight to history (no step to column 0)'
  typ 'first line'; key C-j; typ 'second'; key C-j; typ 'third line here'
  snap M1-multiline-cursor 'draft typed, cursor at end of row 3'
  key Up; snap M1-multiline-cursor 'Up (row 2: column clamped to 6?)'
  key Down; snap M1-multiline-cursor 'Down (row 3: column back to 15 = goal column?)'
  key Up; key Up; snap M1-multiline-cursor 'Up Up (row 1)'
  key Left; key Left; key Left; snap M1-multiline-cursor 'three Left: cursor mid-line on row 1'
  key Up; snap M1-multiline-cursor 'Up on row 1 with the cursor mid-line: history at once, or Home first?'
  key Down; snap M1-multiline-cursor 'Down: is the draft back, cursor where?'
  key C-u; key C-u; key C-u; key C-u

  # M2: goal column across a blank line (changelog 2.1.327).
  begin M2-goal-column 'the column survives a blank or short row'
  typ 'abcdefghij'; key C-j; key C-j; typ 'klmnopqrst'
  key Up; key Up; snap M2-goal-column 'Up Up: row 1 (column 10?)'
  key Down; key Down; snap M2-goal-column 'Down Down: row 3 (column 10 again?)'
  key C-u; key C-u; key C-u; key C-u

  # M3: a long single line that wraps (changelog 2.1.169: visual rows first,
  # history recall enters at the near edge).
  begin M3-wrapped 'Up moves through each wrapped row, then to history; the recalled entry is entered at the near edge'
  typ "$(printf 'w%.0s' {1..230})"
  snap M3-wrapped 'one 230-character line (3 visual rows), cursor at end'
  key Up; snap M3-wrapped 'Up (visual row 2)'
  key Up; snap M3-wrapped 'Up (visual row 1)'
  key Up; snap M3-wrapped 'Up (history: ALPHA prompt; cursor at its end or start?)'
  key Down; snap M3-wrapped 'Down (draft back; cursor row?)'
  key C-u; key C-u; key C-u

  # M4: Ctrl+P / Ctrl+N alias Up / Down (docs table); Down at the last row.
  begin M4-ctrl-p-n 'Ctrl+P at row 2 moves the cursor; at row 1 it recalls history; Down on the last row with a draft does nothing'
  typ 'row one'; key C-j; typ 'row two'
  key C-p; snap M4-ctrl-p-n 'Ctrl+P at row 2 (cursor moves up?)'
  key C-p; snap M4-ctrl-p-n 'Ctrl+P at row 1 (history?)'
  key C-n; key C-n; snap M4-ctrl-p-n 'Ctrl+N Ctrl+N (back at the draft, last row)'
  key Down; snap M4-ctrl-p-n 'Down on the last row, not browsing (nothing?)'
  key C-u; key C-u
  begin M5-down-empty 'Down on an empty composer with no queue, no background work, not browsing'
  key Down; snap M5-down-empty 'Down on empty'
  stop
}

# Starts a long turn and queues ALPHA then BETA (two Enter presses).
queue_two() {
  busy_turn
  typ 'queued ALPHA'; key Enter
  typ 'queued BETA'; key Enter
  sleep 1
}

stage_queue() {
  # Q1: Up on an empty composer with two queued messages (Observed once: both
  # came back as one multi-line draft; the cursor position was not recorded).
  start normal
  queue_two
  begin Q1-take-back-all 'placeholder "Press up to edit queued messages"; Up moves both back, one per line, queue empty; Enter queues one merged entry'
  snap Q1-take-back-all 'two queued'
  key Up; snap Q1-take-back-all 'Up: composer content, cursor, queue list gone?'
  dump_records Q1-take-back-all
  key Up; snap Q1-take-back-all 'Up again on the first row of the taken-back text: history?'
  key Down; snap Q1-take-back-all 'Down'
  key Enter; snap Q1-take-back-all 'Enter: queued again as one entry?'
  dump_records Q1-take-back-all-after-enter
  stop

  # Q2: Up with a draft present, cursor on the first row.
  start normal
  queue_two
  begin Q2-take-back-with-draft 'Up from the first row: queued lines first, then the draft; separator; cursor position'
  typ 'my draft'; snap Q2-take-back-with-draft 'draft typed, two queued'
  key Up; snap Q2-take-back-with-draft 'Up: composer = ALPHA / BETA / draft?  cursor after which character?'
  dump_records Q2-take-back-with-draft
  stop

  # Q3: Up with a multi-line draft only moves the cursor until the first row.
  start normal
  queue_two
  begin Q3-draft-multiline 'Up from row 2 moves the cursor; Up from row 1 takes the queue back (ahead of the draft)'
  typ 'draft line 1'; key C-j; typ 'draft line 2'
  key Up; snap Q3-draft-multiline 'Up from row 2: cursor only, queue untouched?'
  key Up; snap Q3-draft-multiline 'Up from row 1: queued text taken back?'
  stop

  # Q4: Down with queued messages; Down on an empty composer.
  start normal
  queue_two
  begin Q4-down-with-queue 'Down has no queue function: no change on an empty composer or with a draft'
  key Down; snap Q4-down-with-queue 'Down, empty composer, two queued'
  typ 'draft'; key Down; snap Q4-down-with-queue 'Down, draft, two queued'
  key C-u
  key Up; key Down; snap Q4-down-with-queue 'Up (take back) then Down'
  stop

  # Q5: history while messages are queued: is it reachable? what does Up do
  # on an empty composer when the queue is empty but a turn runs?
  start normal
  send_prompt ALPHA
  busy_turn
  begin Q5-history-while-busy 'with nothing queued Up recalls history while the turn runs; after queueing, Up takes back instead'
  key Up; snap Q5-history-while-busy 'Up with nothing queued, turn running'
  key Enter; snap Q5-history-while-busy 'Enter: the recalled prompt is queued; composer empty'
  key Up; snap Q5-history-while-busy 'Up: take back the queued recalled prompt (not history)'
  dump_records Q5-history-while-busy
  stop

  # Q6: shell commands in the queue (docs: taken back only from an empty
  # composer with nothing else queued; the composer switches to shell mode).
  start normal
  busy_turn
  begin Q6-queued-shell 'Up on an empty composer with only a queued shell command: composer in shell mode with the command'
  typ '!echo from-queue'; key Enter; sleep 1
  snap Q6-queued-shell 'queued !echo'
  key Up; snap Q6-queued-shell 'Up: shell mode?'
  stop
}

stage_esc() {
  # E1: Esc with queued messages and a draft (docs: interrupts; queue sent right
  # away; draft kept. Observed 2.1.333 without a draft; older versions pulled
  # the queue back into the prompt).
  start normal
  queue_two
  begin E1-esc-with-queue 'Esc interrupts; ALPHA and BETA are sent next (one message or two?); the typed draft stays in the composer'
  typ 'my draft'; snap E1-esc-with-queue 'before Esc'
  key Escape; sleep 2; snap E1-esc-with-queue 'after Esc'
  wait_idle; snap E1-esc-with-queue 'when idle again: how were ALPHA and BETA delivered (one user block or two)?'
  dump_records E1-esc-with-queue
  stop

  # E2: Ctrl+X Ctrl+S with queued messages and a draft.
  start normal
  queue_two
  begin E2-send-now 'queued messages go now, the draft is queued behind them; the sleep keeps running in the background'
  typ 'my draft'; key C-x; key C-s; sleep 3
  snap E2-send-now 'after Ctrl+X Ctrl+S'
  wait_idle; snap E2-send-now 'when idle'
  dump_records E2-send-now
  stop

  # E3: no key press: the turn ends with two messages queued.
  start normal
  queue_two
  begin E3-turn-end 'after the tool finishes the queued messages are delivered in order; one user message with two lines, or two?'
  wait_for 'FINISHED' 120; wait_idle 120; snap E3-turn-end 'after the turn'
  dump_records E3-turn-end
  key Up; snap E3-turn-end 'Up: which history entry comes first (ALPHA/BETA merged or separate)?'
  key Up; snap E3-turn-end 'Up again'
  stop

  # E4: Esc Esc with text on an idle prompt, then Up.
  start normal
  send_prompt ALPHA
  begin E4-esc-esc-text 'first Esc: "esc again to clear"; second clears and saves the draft to history; Up recalls it with pasted text'
  typ 'draft to wipe'; key Escape; snap E4-esc-esc-text 'first Esc'
  key Escape; snap E4-esc-esc-text 'second Esc'
  key Up; snap E4-esc-esc-text 'Up: the cleared draft (History n/m)?'
  stop
}

stage_search() {
  start normal
  send_prompt ALPHA; send_prompt BRAVO; send_prompt CHARLIE
  begin S1-search-keys 'inline search: Ctrl+R older, Tab/Esc accept, Enter executes, Ctrl+C restores the original; what Up and Down do'
  typ 'draft'; key C-r; typ 'craft-ux-probe'; snap S1-search-keys 'Ctrl+R + query'
  key Up; snap S1-search-keys 'Up inside the search'
  key Down; snap S1-search-keys 'Down inside the search'
  key C-r; snap S1-search-keys 'Ctrl+R again: next older match'
  key C-c; snap S1-search-keys 'Ctrl+C: original draft restored?'
  begin S2-search-accept 'Tab and Esc accept the match for editing; Enter accepts and submits it'
  key C-u; key C-r; typ 'BRAVO'; key Tab; snap S2-search-accept 'Tab'
  key C-u; key C-r; typ 'BRAVO'; key Escape; snap S2-search-accept 'Esc'
  key C-u; key C-r; typ 'BRAVO'; key Enter; sleep 2; snap S2-search-accept 'Enter (submitted at once?)'
  wait_idle
  begin S3-stash 'Ctrl+S with text stashes and clears; on an empty prompt restores; with both: ?'
  typ 'stash me'; key C-s; snap S3-stash 'after Ctrl+S (toast, empty)'
  typ 'second draft'; key C-s; snap S3-stash 'Ctrl+S with a draft while one is stashed'
  key C-s; snap S3-stash 'Ctrl+S again'
  stop
}

stage_vim() {
  start vim
  send_prompt ALPHA; send_prompt BRAVO
  begin V1-vim-history 'NORMAL mode: k and Up at the first row recall history; j and Down at the last row go newer'
  key Escape; snap V1-vim-history 'Esc: NORMAL on an empty prompt'
  key k; snap V1-vim-history 'k on empty'
  key Up; snap V1-vim-history 'Up'
  key j; snap V1-vim-history 'j'
  key Escape; key i; typ 'one'; key C-j; typ 'two'; key Escape
  key k; snap V1-vim-history 'k from row 2 (cursor only)'
  key k; snap V1-vim-history 'k on row 1: history? (docs: at the beginning of input)'
  key C-u
  stop
  start vim
  queue_two
  begin V2-vim-queue 'NORMAL mode, empty composer, queued messages: do k and Up take the queue back?'
  key Escape; key k; snap V2-vim-queue 'k'
  key Up; snap V2-vim-queue 'Up'
  begin V3-vim-esc-queue 'INSERT mode Esc with queued messages enters NORMAL and does not interrupt; second Esc interrupts'
  key i; key Escape; snap V3-vim-esc-queue 'Esc in INSERT'
  key Escape; sleep 2; snap V3-vim-esc-queue 'Esc in NORMAL (interrupt?)'
  stop
}

for s in "${STAGES[@]}"; do
  echo "== stage $s"
  "stage_$s"
done
echo "Wrote captures under $OUT"
