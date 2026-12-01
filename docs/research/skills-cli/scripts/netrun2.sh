#!/bin/bash
# Per-command telemetry attempts under netguard. $1 = on|off
S=$STUDY
P=$S/project-net
C=$S/ai-skills-copy
export NG_TAG="telemetry-$1"
[ "$1" = "on" ] && export TELEMETRY=on
L="$S/logs/netguard-$NG_TAG.log"
rm -f "$L"; touch "$L"
for args in "add $C --full-depth -s std -s python-project -a claude-code -a universal -y" "add $C --full-depth -s std -g -a universal -y" "list" "check" "update -p -y" "check -g" "remove std -y" "remove python-project -g -y" "remove --all"; do
  before=$(grep -c BLOCKED "$L")
  bash "$S/scripts/skg.sh" "$P" $args >/dev/null 2>&1
  after=$(grep -c BLOCKED "$L")
  echo "skills ${args//$C/<copy>}  ->  blocked network attempts: $((after-before))"
done
echo "--- distinct blocked targets:"
grep BLOCKED "$L" | sed 's/^[0-9]* //' | sort | uniq -c
