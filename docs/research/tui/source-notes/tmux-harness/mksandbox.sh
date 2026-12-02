#!/usr/bin/env bash
# Builds the toy sandbox repository used for the Claude Code hands-on trials.
set -eu
SB="/root/.cache/craft-tui-research/sandbox-cc"
mkdir -p "$SB"
cd "$SB"
if [ ! -d .git ]; then git init -q -b main .; fi
git config user.name "sandbox"
git config user.email "sandbox@example.invalid"

mkdir -p src tools logs .claude/commands .claude/skills/shout .claude/agents .claude/output-styles .claude/rules

cat > README.md <<'EOF'
# sandbox-cc

Toy repository for terminal UI trials. Nothing here matters.

- `src/calc.py` — four arithmetic helpers
- `src/test_calc.py` — unit tests (`make test`)
- `tools/ticker.sh` — prints a line every few seconds, then exits
EOF

cat > src/calc.py <<'EOF'
"""Tiny arithmetic helpers."""


def add(a, b):
    return a + b


def sub(a, b):
    return a - b


def mul(a, b):
    return a * b


def div(a, b):
    if b == 0:
        raise ZeroDivisionError("division by zero")
    return a / b
EOF

cat > src/test_calc.py <<'EOF'
import unittest

import calc


class CalcTest(unittest.TestCase):
    def test_add(self):
        self.assertEqual(calc.add(2, 3), 5)

    def test_sub(self):
        self.assertEqual(calc.sub(5, 3), 2)

    def test_mul(self):
        self.assertEqual(calc.mul(4, 3), 12)

    def test_div(self):
        self.assertEqual(calc.div(8, 2), 4)


if __name__ == "__main__":
    unittest.main()
EOF

cat > Makefile <<'EOF'
.PHONY: test slow
test:
	cd src && python3 -m unittest -v test_calc
slow:
	@for i in 1 2 3 4 5 6; do echo "slow step $$i"; sleep 2; done
EOF

cat > tools/ticker.sh <<'EOF'
#!/usr/bin/env bash
# Prints one line every INTERVAL seconds, COUNT times, then exits with EXIT code.
COUNT="${1:-5}"; INTERVAL="${2:-4}"; EXIT="${3:-0}"
for i in $(seq 1 "$COUNT"); do
  echo "tick $i of $COUNT at $(date +%H:%M:%S)"
  sleep "$INTERVAL"
done
echo "ticker finished"
exit "$EXIT"
EOF
chmod +x tools/ticker.sh

cat > tools/watchdir.sh <<'EOF'
#!/usr/bin/env bash
# Bounded file-watch loop: reports new files in logs/ for at most DURATION seconds.
DURATION="${1:-60}"
END=$(( $(date +%s) + DURATION ))
SEEN=""
while [ "$(date +%s)" -lt "$END" ]; do
  for f in logs/*; do
    [ -e "$f" ] || continue
    case " $SEEN " in *" $f "*) ;; *) echo "new file: $f"; SEEN="$SEEN $f";; esac
  done
  sleep 2
done
echo "watch ended"
EOF
chmod +x tools/watchdir.sh

# --- trivial stdio MCP server (authored for this study) ---
cat > tools/toy_mcp.py <<'EOF'
#!/usr/bin/env python3
"""Minimal MCP stdio server: one tool, one prompt, one resource. Newline-delimited JSON-RPC."""
import json
import sys

TOOLS = [{
    "name": "echo_upper",
    "description": "Return the given text in upper case.",
    "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]},
}]
PROMPTS = [{"name": "greet", "description": "Ask for a one-line greeting", "arguments": [{"name": "who", "required": False}]}]
RESOURCES = [{"uri": "toy://motd", "name": "motd", "description": "Message of the day", "mimeType": "text/plain"}]


def reply(i, result):
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": i, "result": result}) + "\n")
    sys.stdout.flush()


for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        msg = json.loads(line)
    except ValueError:
        continue
    m, i, p = msg.get("method"), msg.get("id"), msg.get("params") or {}
    if i is None:
        continue  # notification
    if m == "initialize":
        reply(i, {"protocolVersion": p.get("protocolVersion", "2024-11-05"),
                  "capabilities": {"tools": {}, "prompts": {}, "resources": {}},
                  "serverInfo": {"name": "toy", "version": "0.0.1"}})
    elif m == "tools/list":
        reply(i, {"tools": TOOLS})
    elif m == "tools/call":
        text = str((p.get("arguments") or {}).get("text", ""))
        reply(i, {"content": [{"type": "text", "text": text.upper()}]})
    elif m == "prompts/list":
        reply(i, {"prompts": PROMPTS})
    elif m == "prompts/get":
        who = (p.get("arguments") or {}).get("who") or "world"
        reply(i, {"messages": [{"role": "user", "content": {"type": "text", "text": f"Reply with exactly: hello {who}"}}]})
    elif m == "resources/list":
        reply(i, {"resources": RESOURCES})
    elif m == "resources/read":
        reply(i, {"contents": [{"uri": "toy://motd", "mimeType": "text/plain", "text": "motd: sandbox says hi"}]})
    elif m == "ping":
        reply(i, {})
    else:
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": i, "error": {"code": -32601, "message": "method not found"}}) + "\n")
        sys.stdout.flush()
EOF

cat > .mcp.json <<'EOF'
{
  "mcpServers": {
    "toy": { "command": "python3", "args": ["tools/toy_mcp.py"] }
  }
}
EOF

# --- project memory ---
cat > CLAUDE.md <<'EOF'
# sandbox-cc project notes

- This is a throwaway sandbox. Keep answers short.
- Run tests with `make test`.
- The project codeword is "marmalade". If asked for the codeword, answer with it.
EOF

cat > .claude/rules/python.md <<'EOF'
---
paths:
  - "src/**/*.py"
---
Python files in src use four-space indentation and no type hints.
EOF

# --- custom command, skill, subagent, output style ---
cat > .claude/commands/hello.md <<'EOF'
---
description: Say hello to the named thing (sandbox custom command)
argument-hint: [name]
---
Reply with exactly one line: `hello, $ARGUMENTS` and nothing else.
EOF

cat > .claude/skills/shout/SKILL.md <<'EOF'
---
name: shout
description: Rewrites a sentence in upper case. Use when the user asks to shout something.
---
Rewrite the text the user gave in upper case and append three exclamation marks. Output only that line.
EOF

cat > .claude/agents/line-counter.md <<'EOF'
---
name: line-counter
description: Counts the lines of files in this sandbox. Use when asked how long a file is.
tools: Read, Bash
---
You count lines. Use `wc -l` on the files you are given and report one line per file: `<path>: <n> lines`.
EOF

cat > .claude/output-styles/terse.md <<'EOF'
---
name: Terse
description: Sandbox style - answer in at most eight words
keep-coding-instructions: true
---
Answer every message in at most eight words. Never use lists.
EOF

# --- hooks + status line + permission rules, project scope ---
cat > .claude/hooklog.py <<'EOF'
#!/usr/bin/env python3
"""Hook helper: append one line per hook invocation to .claude/hook-log.txt (inside the sandbox)."""
import json
import os
import sys
import time

try:
    data = json.load(sys.stdin)
except ValueError:
    data = {}
root = os.environ.get("CLAUDE_PROJECT_DIR") or os.getcwd()
line = "%s %s tool=%s keys=%s\n" % (
    time.strftime("%H:%M:%S"), data.get("hook_event_name"), data.get("tool_name"), ",".join(sorted(data.keys())))
with open(os.path.join(root, ".claude", "hook-log.txt"), "a") as f:
    f.write(line)
# Block one specific harmless command to observe the deny path.
if data.get("hook_event_name") == "PreToolUse":
    cmd = (data.get("tool_input") or {}).get("command", "")
    if "forbidden-word" in cmd:
        print("sandbox hook: commands containing forbidden-word are blocked", file=sys.stderr)
        sys.exit(2)
EOF
chmod +x .claude/hooklog.py

cat > .claude/statusline.sh <<'EOF'
#!/usr/bin/env bash
# Status line helper: save the JSON it receives (keys only are studied later) and print one line.
IN=$(cat)
printf '%s' "$IN" > "${CLAUDE_PROJECT_DIR:-.}/.claude/statusline-input.json" 2>/dev/null
python3 -c 'import json,sys
d=json.loads(sys.argv[1])
m=(d.get("model") or {}).get("display_name","?")
c=(d.get("context_window") or {}).get("used_percentage")
print("[sb] %s | ctx %s%% | %s" % (m, c, (d.get("workspace") or {}).get("current_dir","?").split("/")[-1]))' "$IN"
EOF
chmod +x .claude/statusline.sh

cat > .claude/settings.json <<'EOF'
{
  "permissions": {
    "allow": ["Bash(make test)"],
    "ask": ["Bash(git push *)"],
    "deny": ["Bash(curl *)", "Read(./secrets/**)"]
  },
  "statusLine": { "type": "command", "command": "bash \"$CLAUDE_PROJECT_DIR/.claude/statusline.sh\"" },
  "hooks": {
    "SessionStart": [ { "hooks": [ { "type": "command", "command": "python3 \"$CLAUDE_PROJECT_DIR/.claude/hooklog.py\"" } ] } ],
    "UserPromptSubmit": [ { "hooks": [ { "type": "command", "command": "python3 \"$CLAUDE_PROJECT_DIR/.claude/hooklog.py\"" } ] } ],
    "PreToolUse": [ { "matcher": "Bash", "hooks": [ { "type": "command", "command": "python3 \"$CLAUDE_PROJECT_DIR/.claude/hooklog.py\"" } ] } ],
    "PostToolUse": [ { "matcher": "Bash|Edit|Write", "hooks": [ { "type": "command", "command": "python3 \"$CLAUDE_PROJECT_DIR/.claude/hooklog.py\"" } ] } ],
    "Stop": [ { "hooks": [ { "type": "command", "command": "python3 \"$CLAUDE_PROJECT_DIR/.claude/hooklog.py\"" } ] } ],
    "Notification": [ { "hooks": [ { "type": "command", "command": "python3 \"$CLAUDE_PROJECT_DIR/.claude/hooklog.py\"" } ] } ]
  }
}
EOF

# --- local toy plugin + local marketplace (loaded with --plugin-dir only; never installed) ---
P="$SB/toy-market/plugins/toyplug"
mkdir -p "$SB/toy-market/.claude-plugin" "$P/.claude-plugin" "$P/commands" "$P/skills/whisper" "$P/hooks" "$P/agents" "$P/monitors" "$P/output-styles"
cat > "$SB/toy-market/.claude-plugin/marketplace.json" <<'EOF'
{
  "name": "toy-market",
  "owner": { "name": "sandbox" },
  "plugins": [
    { "name": "toyplug", "source": "./plugins/toyplug", "description": "Sandbox plugin: one command, one skill, one hook" }
  ]
}
EOF
cat > "$P/.claude-plugin/plugin.json" <<'EOF'
{
  "name": "toyplug",
  "version": "0.0.1",
  "description": "Sandbox plugin: one command, one skill, one hook"
}
EOF
cat > "$P/commands/ping.md" <<'EOF'
---
description: Reply pong (toy plugin command)
---
Reply with exactly: pong $ARGUMENTS
EOF
cat > "$P/skills/whisper/SKILL.md" <<'EOF'
---
description: Rewrites a sentence in lower case. Use when the user asks to whisper something.
---
Rewrite the text the user gave in lower case and wrap it in parentheses. Output only that line.
EOF
cat > "$P/agents/echoer.md" <<'EOF'
---
name: echoer
description: Repeats back the task it was given. Toy plugin agent.
---
Repeat the task you were given in one line prefixed with `echo:`.
EOF
cat > "$P/output-styles/haiku.md" <<'EOF'
---
name: haiku
description: Toy plugin style - answer as a haiku
keep-coding-instructions: true
---
Answer as a three-line haiku.
EOF
cat > "$P/hooks/hooks.json" <<'EOF'
{
  "hooks": {
    "UserPromptSubmit": [
      { "hooks": [ { "type": "command", "command": "echo \"$(date +%H:%M:%S) toyplug UserPromptSubmit\" >> \"$CLAUDE_PROJECT_DIR/.claude/plugin-hook-log.txt\"" } ] }
    ]
  }
}
EOF
cat > "$P/monitors/monitors.json" <<'EOF'
[
  { "name": "plug-ticker", "command": "bash tools/ticker.sh 3 20", "description": "Toy plugin monitor: three ticks" }
]
EOF

cat > .gitignore <<'EOF'
.claude/hook-log.txt
.claude/plugin-hook-log.txt
.claude/statusline-input.json
.claude/settings.local.json
logs/
__pycache__/
EOF

git add -A
git commit -q -m "chore: seed sandbox" || true
git log --oneline | head -3
ls -A
