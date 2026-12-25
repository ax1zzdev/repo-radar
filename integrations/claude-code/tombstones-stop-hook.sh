#!/bin/sh
# Never block a second Stop or ask Claude to fix a broken installation.
if command -v jq >/dev/null 2>&1; then
    cwd=$(jq -er 'select(.stop_hook_active != true) | .cwd // empty') || exit 0
    block() { jq -Rs '{decision:"block",reason:.}'; }
elif command -v python3 >/dev/null 2>&1; then
    cwd=$(python3 -c 'import json,sys
event=json.load(sys.stdin)
if not event.get("stop_hook_active"): print(event["cwd"])') || exit 0
    block() { python3 -c 'import json,sys; print(json.dumps(dict(decision="block",reason=sys.stdin.read())))'; }
else
    # Without a JSON library, handle only plain, unescaped directory names.
    event=$(tr -d '\n\r')
    printf '%s\n' "$event" | grep -Eq '"stop_hook_active"[[:space:]]*:[[:space:]]*true' && exit 0
    cwd=$(printf '%s\n' "$event" | sed -n 's/.*"cwd"[[:space:]]*:[[:space:]]*"\([^"\\]*\)".*/\1/p')
    block() { return 1; }
fi
[ -n "$cwd" ] && [ -f "$cwd/.repo-radar-tombstones.toml" ] || exit 0
report=$(repo-radar check "$cwd")
case $? in
    1) printf '%s\n' "$report" | block || { printf '%s\n' "$report" >&2; exit 2; } ;;
    0) ;;
    *) printf '%s\n' "$report" >&2 ;;
esac
exit 0
