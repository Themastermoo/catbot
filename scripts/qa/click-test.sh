#!/usr/bin/env bash
# Catbot's click test: opens the real desktop app on a hidden display, against a Catbot server
# with a stand-in AI and a test home made for it, and clicks all over it for a while. It fails if
# the app or the server panics, and says where.
#
# It would have caught both crashes of 2026-11-28 (the window panicking as it opened). Run it
# before each release:
#
#     bash scripts/qa/click-test.sh            # 400 clicks
#     CLICKS=1000 SEED=7 bash scripts/qa/click-test.sh
#
# Needs: xvfb, xdotool, python3, curl (sudo apt install xvfb xdotool). ImageMagick's `import`,
# if it's there, keeps a screenshot of a panic.
#
# Safe on your own computer: your Catbot, its chats and your keys are never touched (the test has
# its own home folder and an emptied environment), and nothing reaches outside this computer:
# every outside service points at a dead local address, the AI is the tests' stand-in, Ollama and
# LM Studio are stand-ins too, and links open nowhere.
set -euo pipefail

REPO="$(cd "$(dirname "$0")/../.." && pwd)"
CLICKS="${CLICKS:-400}"
SEED="${SEED:-$RANDOM}"

missing=()
for need in xvfb-run:xvfb xdotool:xdotool python3:python3 curl:curl; do
  command -v "${need%%:*}" >/dev/null || missing+=("${need#*:}")
done
if ((${#missing[@]})); then
  echo "The click test needs: sudo apt install ${missing[*]}" >&2
  exit 2
fi

cd "$REPO"
echo "Building Catbot and its desktop app (debug)…"
cargo build -q -p catbot
cargo build -q -p catbot-ui --no-default-features --features desktop

T="$(mktemp -d "${TMPDIR:-/tmp}/catbot-click-test.XXXXXX")"
OUT="$REPO/target/click-test"
rm -rf "$OUT" && mkdir -p "$OUT"
SERVER=""
finish() {
  [[ -n $SERVER ]] && kill "$SERVER" 2>/dev/null || true
  cp "$T"/*.log "$OUT"/ 2>/dev/null || true
  rm -rf "$T"
}
trap finish EXIT

mkdir -p "$T/home" "$T/user" "$T/run" "$T/bin" "$T/memory"
chmod 700 "$T/run"
# Stand-ins: links and pages open nowhere; Ollama and LM Studio's programs do nothing.
for program in xdg-open gio sensible-browser firefox ollama lms; do
  printf '#!/bin/sh\nexit 0\n' > "$T/bin/$program"
  chmod +x "$T/bin/$program"
done
printf '#!/bin/sh\nexec python3 %q "$@"\n' "$REPO/crates/catbot/tests/fake-claude.py" > "$T/bin/claude"
chmod +x "$T/bin/claude"

PORT="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
DEAD="http://127.0.0.1:9"
# Only what the test needs: nothing from your own environment (keys, tokens) gets in.
TEST_ENV=(
  "PATH=$T/bin:/usr/local/bin:/usr/bin:/bin"
  "HOME=$T/user" "XDG_RUNTIME_DIR=$T/run" "LANG=${LANG:-C.UTF-8}"
  "RUST_BACKTRACE=1" "CATBOT_HOME=$T/home" "GROK_HOME=$T/user/.grok" "CATBOT_MEMORY=$T/memory"
  "CATBOT_CODEX=$T/user/.codex" "CATBOT_AGENTS_DIR=$T/user/agents"
  "CATBOT_OPEN_WITH=true" "BROWSER=true"
  "CATBOT_OLLAMA_PROGRAM=$T/bin/ollama" "CATBOT_LOCAL_AI_URL=$DEAD/v1"
  "CATBOT_GITHUB_API=$DEAD" "CATBOT_CLAUDE_USAGE_URL=$DEAD" "CATBOT_BOAT_API=$DEAD"
  "CATBOT_COMPOSIO_API=$DEAD" "CATBOT_CLOUDFLARE_API=$DEAD" "CATBOT_NETLIFY_API=$DEAD"
  "CATBOT_OPENROUTER_AUTH=$DEAD" "CATBOT_CHATGPT_AUTH=$DEAD"
  "CATBOT_URL=http://127.0.0.1:$PORT"
)

env -i "${TEST_ENV[@]}" "$REPO/target/debug/catbot" serve --listen "127.0.0.1:$PORT" --upstream off --remote off --cli "$T/bin/claude" > "$T/server.log" 2>&1 &
SERVER=$!
for _ in $(seq 1 50); do
  curl -sf "http://127.0.0.1:$PORT/api/bots" >/dev/null && break
  sleep 0.2
done

echo "Making a test team (four bots, a department, a channel, a burst, a question, an approval)…"
api() { curl -sf -X "$1" "http://127.0.0.1:$PORT$2" -H 'content-type: application/json' ${3:+-d "$3"}; }
id_of() { python3 -c 'import sys, json; print(json.load(sys.stdin)[sys.argv[1]]["id"])' "$1"; }
ids=()
for name in Gamewright Codemonkey Consultant Palette; do
  ids+=("$(api POST /api/bots "{\"name\":\"$name\",\"soul\":\"\"}" | id_of bot)")
done
api POST /api/departments "{\"name\":\"Studio Team\",\"botIds\":[\"${ids[0]}\",\"${ids[1]}\",\"${ids[2]}\"]}" >/dev/null
channel="$(api POST /api/channels "{\"name\":\"Studio\",\"members\":[\"${ids[0]}\",\"${ids[1]}\",\"${ids[2]}\",\"${ids[3]}\"],\"lead\":\"${ids[0]}\"}" | id_of bot)"
say() { api POST "/api/bots/$1/messages" "{\"text\":\"$2\"}" >/dev/null; sleep "${3:-3}"; }
say "$channel" "hello team"
say "$channel" "@Codemonkey please build step 1" 4
say "${ids[0]}" '**hello** with `code` and a list:\n- one\n- two'
say "${ids[0]}" "burst: North, South, fail East" 7
say "${ids[1]}" "question"
say "${ids[2]}" "approve"
api POST /api/scheduled "{\"botId\":\"${ids[3]}\",\"text\":\"later\",\"at\":$(( ($(date +%s) + 86400) * 1000 ))}" >/dev/null
api POST /api/board "{\"title\":\"Build the econ module\",\"botId\":\"${ids[1]}\"}" >/dev/null

# The clicks: a grid over the window, shuffled, a few screens' worth scrolled down too, Escape now
# and then to close what opened, Ctrl+, for Settings. Stops at the first panic.
python3 - "$CLICKS" "$SEED" "$T" "$REPO/target/debug/catbot-ui" > "$T/clicks.sh" <<'PLAN'
import random, sys
clicks, seed, tmp, app = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3], sys.argv[4]
rng = random.Random(seed)
grid = [(x, y) for x in range(20, 1261, 60) for y in range(15, 786, 30)]
out = [f'"{app}" > "{tmp}/app.log" 2>&1 & APP=$!', "sleep 15"]
check = f'if grep -q panicked "{tmp}/app.log" "{tmp}/server.log"; then echo "$n" > "{tmp}/panic-at"; import -window root "{tmp}/panic.png" 2>/dev/null; kill $APP; exit 0; fi'
for n in range(1, clicks + 1):
    if n % 50 == 1:
        down = rng.choice([0, 0, 8, 16, 30, 45])
        out.append("xdotool mousemove 640 400; for i in $(seq 80); do xdotool click 4; done")
        out.append(f"for i in $(seq {down}); do xdotool click 5; done; sleep 0.4")
    x, y = rng.choice(grid)
    out.append(f"n={n}; xdotool mousemove {x} {y} click 1; sleep 0.35")
    if n % 7 == 0:
        out.append("xdotool key Escape; sleep 0.2")
    if n % 60 == 30:
        out.append("xdotool key ctrl+comma; sleep 0.8; xdotool key Escape")
    out.append(check)
out.append("kill $APP")
print("\n".join(out))
PLAN

echo "Clicking $CLICKS times (seed $SEED)…"
env -i "${TEST_ENV[@]}" xvfb-run -a -s "-screen 0 1280x800x24" bash "$T/clicks.sh"

if [[ -f $T/panic-at ]]; then
  echo
  echo "PANIC after click $(cat "$T/panic-at") (seed $SEED; run again with SEED=$SEED to repeat it):"
  grep -h -A4 panicked "$T/app.log" "$T/server.log" | head -20
  [[ -f $T/panic.png ]] && cp "$T/panic.png" "$OUT/" && echo "Screenshot: $OUT/panic.png"
  echo "Logs: $OUT/"
  exit 1
fi
echo "No panics in $CLICKS clicks (seed $SEED). Logs: $OUT/"
