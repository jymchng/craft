#!/bin/sh
# A scripted stand-in for the tmux executable. Tests only.
#
# It never talks to a tmux server. Its behaviour is chosen with environment
# variables, which the tests pass through ProcessTmuxExec::set_env:
#
#   FAKE_TMUX_VERSION    what `-V` prints, in every mode (default "tmux 3.6")
#   FAKE_TMUX_MODE       what every other command does:
#       print    write $FAKE_TMUX_STDOUT to standard output, exit 0
#       fail     write $FAKE_TMUX_STDERR to standard error, exit $FAKE_TMUX_EXIT (default 1)
#       hang     sleep for ten minutes (to prove timeout and cancellation kill it)
#       flood    write 300000 bytes to standard output, exit 0
#       signal   kill itself with SIGKILL
#       stdin    copy standard input to standard output
#   FAKE_TMUX_ARGS_FILE  append every argument, one per line, to this file
#   FAKE_TMUX_ENV_FILE   write the complete environment to this file
#   FAKE_TMUX_PID_FILE   write this process's id to this file

if [ -n "${FAKE_TMUX_ARGS_FILE:-}" ]; then
  for arg in "$@"; do
    printf '%s\n' "$arg" >>"$FAKE_TMUX_ARGS_FILE"
  done
fi
if [ -n "${FAKE_TMUX_ENV_FILE:-}" ]; then
  env >"$FAKE_TMUX_ENV_FILE"
fi
if [ -n "${FAKE_TMUX_PID_FILE:-}" ]; then
  printf '%s\n' "$$" >"$FAKE_TMUX_PID_FILE"
fi

for arg in "$@"; do
  last=$arg
done
if [ "${last:-}" = "-V" ]; then
  printf '%s\n' "${FAKE_TMUX_VERSION:-tmux 3.6}"
  exit 0
fi

case "${FAKE_TMUX_MODE:-print}" in
  print)
    printf '%s' "${FAKE_TMUX_STDOUT:-}"
    exit 0
    ;;
  fail)
    printf '%s\n' "${FAKE_TMUX_STDERR:-}" >&2
    exit "${FAKE_TMUX_EXIT:-1}"
    ;;
  hang)
    exec sleep 600
    ;;
  flood)
    head -c 300000 /dev/zero | tr '\000' 'x'
    exit 0
    ;;
  signal)
    kill -KILL "$$"
    ;;
  stdin)
    cat
    exit 0
    ;;
  *)
    printf 'fake tmux: unknown mode\n' >&2
    exit 64
    ;;
esac
