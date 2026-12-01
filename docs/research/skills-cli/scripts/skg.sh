#!/bin/bash
# Like sk.sh but with the netguard preload and npm offline. TELEMETRY=on leaves telemetry ENABLED (still blocked by netguard).
# Usage: skg.sh <cwd> <skills args...>
S=$STUDY
H=$S/home
CWD="$1"; shift
cd "$CWD" || exit 99
TEL=(DISABLE_TELEMETRY=1 DO_NOT_TRACK=1)
[ "$TELEMETRY" = "on" ] && TEL=()
exec env -i \
  PATH=/root/.local/bin:/root/.nvm/versions/node/v21.7.3/bin:/usr/bin:/bin \
  HOME="$H" \
  XDG_CONFIG_HOME="$H/.config" XDG_STATE_HOME="$H/.local/state" XDG_DATA_HOME="$H/.local/share" XDG_CACHE_HOME="$H/.cache" \
  TMPDIR="$H/tmp" CLAUDE_CONFIG_DIR="$H/.claude" CODEX_HOME="$H/.codex" \
  npm_config_cache="$H/npm-cache" npm_config_prefix="$H/npm-prefix" npm_config_update_notifier=false npm_config_fund=false npm_config_audit=false npm_config_offline=true \
  NODE_OPTIONS="--import $S/scripts/netguard.mjs" NETGUARD_LOG="$S/logs/netguard-${NG_TAG:-run}.log" \
  "${TEL[@]}" \
  NO_COLOR=1 GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null \
  npx --yes skills@1.9.1 "$@"
