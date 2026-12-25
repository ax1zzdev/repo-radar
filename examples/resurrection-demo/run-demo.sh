#!/bin/sh
set -eu
cd "$(dirname "$0")"

echo "1. Search both modules for the retired identifiers"
status=0
grep -Ein 'cash_on_delivery|collectCash|PAY_AT_DOOR' src/*.py || status=$?
case $status in
    1) echo "grep: 0 matches" ;;
    0) echo "Unexpected regex match" >&2; exit 1 ;;
    *) exit "$status" ;;
esac

echo "2. Check the behavior with MultilingualE5Small"
status=0
report=$(repo-radar check . --json) || status=$?
printf '%s\nrepo-radar check exited %s\n' "$report" "$status"
if [ "$status" -ne 1 ] ||
    ! printf '%s\n' "$report" | grep -Fq '"path":"src/legacy_billing_fallback.py"' ||
    ! printf '%s\n' "$report" | grep -Fq '"tag":"sem"' ||
    printf '%s\n' "$report" | grep -Fq '"path":"src/checkout.py"'; then
    echo "Expected a semantic violation only in the rewritten module." >&2
    exit 1
fi
