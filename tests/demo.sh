#!/usr/bin/env bash
# Follows examples/demo/README.md, so that the first thing a new user runs cannot
# quietly stop working.
#
# Run only on a disposable development host. Usage:
#   LIFEBOAT=/path/to/lifeboat tests/demo.sh
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIFEBOAT="${LIFEBOAT:?set LIFEBOAT to the lifeboat binary}"
WORK="$(mktemp -d /tmp/lbdemo.XXXXXX)"
FAILURES=0

expect() { # description expected actual
  if [ "$2" = "$3" ]; then
    printf '  ok    %s (%s)\n' "$1" "$3"
  else
    FAILURES=$((FAILURES + 1))
    printf '  FAIL  %s: expected %s, got %s\n' "$1" "$2" "$3"
  fi
}

teardown() {
  trap '' INT TERM HUP
  (cd "$WORK/demo" && setsid --wait "$LIFEBOAT" --state-dir "$WORK/state" cleanup --all) >/dev/null 2>&1
  setsid --wait docker compose -f "$WORK/demo/compose.yaml" down --volumes >/dev/null 2>&1
  setsid --wait docker image rm lifeboat-demo/shelf:1.0 lifeboat-demo/shelf:2.0 \
    lifeboat-demo/shelf:2.1 >/dev/null 2>&1
  rm -rf "$WORK"
}
trap teardown EXIT
trap 'exit 130' INT TERM HUP

cp -r "$ROOT/examples/demo" "$WORK/demo"
cd "$WORK/demo" || exit 1
for version in 1.0 2.0 2.1; do
  docker build -q --build-arg "APP_VERSION=$version" -t "lifeboat-demo/shelf:$version" app >/dev/null || exit 1
done
docker compose up --detach --wait >/dev/null 2>&1 || { docker compose logs | tail -30; exit 1; }

visible() { docker compose exec -T app wget -qO- http://127.0.0.1:8000/api/books; }
expect "production shows every book" '{"count": 1200}' "$(visible)"

rehearse() { # version
  "$LIFEBOAT" --state-dir "$WORK/state" check --candidate "app=lifeboat-demo/shelf:$1" \
    --yes >"$WORK/$1.txt" 2>"$WORK/$1.log"
}

rehearse 2.0
expect "the broken upgrade fails" 1 $?
# The documentation site quotes these numbers.
if grep -q 'baseline 1200, candidate 836' "$WORK/2.0.txt"; then
  printf '  ok    it names the missing books\n'
else
  FAILURES=$((FAILURES + 1))
  printf '  FAIL  the reason is missing\n'
  cat "$WORK/2.0.txt"
  tail -20 "$WORK/2.0.log"
fi

rehearse 2.1
code=$?
expect "the fixed upgrade passes" 0 "$code"
[ "$code" = 0 ] || { cat "$WORK/2.1.txt"; tail -20 "$WORK/2.1.log"; }

expect "production is as it was" '{"count": 1200}' "$(visible)"

printf '\n=== demo: %d failed\n' "$FAILURES"
[ "$FAILURES" -eq 0 ]
