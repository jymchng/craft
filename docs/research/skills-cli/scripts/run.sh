#!/bin/bash
# Usage: run.sh <logname> <cwd> <skills args...>  -> runs sk.sh, saves cleaned transcript to logs/<logname>.txt
S=$STUDY
LOG="$S/logs/$1.txt"; shift
CWD="$1"; shift
{
  echo "\$ (cwd=$CWD) npx --yes skills@1.9.1 $*"
  bash "$S/scripts/sk.sh" "$CWD" "$@" 2>&1 | sed -E 's/\x1b\[[0-9;?]*[A-Za-z]//g; s/\r/\n/g' | grep -v '^[[:space:]]*$' | grep -v 'Discovering skills' | grep -Ev '^[█╗╔╝═║╚ ]+$'
  echo "exit=${PIPESTATUS[0]}"
} | tee "$LOG"
