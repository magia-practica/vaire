#!/bin/sh
# Fake `claude` for extraction tests. All state lives next to this script, so each
# test copies it into its own temp dir: no env vars, no PATH changes.
#   response_<n>.json  canned stdout for the n-th call (the last one repeats)
#   sleep              if present, seconds to sleep before answering
# Records argv, stdin and cwd of the latest call as argv.txt, stdin.txt, cwd.txt.
d=$(dirname "$0")
n=$(cat "$d/count" 2>/dev/null || echo 0)
n=$((n + 1))
echo "$n" > "$d/count"
printf '%s\n' "$@" > "$d/argv.txt"
cat > "$d/stdin.txt"
pwd > "$d/cwd.txt"
env > "$d/env.txt"
[ -f "$d/sleep" ] && sleep "$(cat "$d/sleep")"
f="$d/response_$n.json"
if [ ! -f "$f" ]; then
  f=$(ls "$d"/response_*.json | sort -t_ -k2 -n | tail -1)
fi
cat "$f"
