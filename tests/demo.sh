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
  # The upgraded database has a volume of its own.
  docker volume ls -q --filter name=lifeboat-demo_ | xargs -r docker volume rm >/dev/null 2>&1
  setsid --wait docker image rm lifeboat-demo/shelf:1.0 lifeboat-demo/shelf:2.0 \
    lifeboat-demo/shelf:2.1 lifeboat-demo/shelf:3.0 >/dev/null 2>&1
  rm -rf "$WORK"
}
trap teardown EXIT
trap 'exit 130' INT TERM HUP

cp -r "$ROOT/examples/demo" "$WORK/demo"
cd "$WORK/demo" || exit 1
for version in 1.0 2.0 2.1 3.0; do
  docker build -q --build-arg "APP_VERSION=$version" -t "lifeboat-demo/shelf:$version" app >/dev/null || exit 1
done
docker compose up --detach --wait >/dev/null 2>&1 || { docker compose logs | tail -30; exit 1; }

visible() { docker compose exec -T app wget -qO- http://127.0.0.1:8000/api/books; }
expect "production shows every book" '{"count": 1200}' "$(visible)"

rehearse() { # label version [lifeboat arguments]
  label=$1 version=${2:-$1}
  shift
  [ $# -gt 0 ] && shift
  "$LIFEBOAT" --state-dir "$WORK/state" check --candidate "app=lifeboat-demo/shelf:$version" \
    --yes "$@" >"$WORK/$label.txt" 2>"$WORK/$label.log"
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

rehearse 2.1 2.1
code=$?
expect "the fixed upgrade passes" 0 "$code"
[ "$code" = 0 ] || { cat "$WORK/2.1.txt"; tail -20 "$WORK/2.1.log"; }

# Going back. 2.1 only adds a column, so 1.0 still works on its data.
rehearse 2.1-back 2.1 --rollback
expect "an additive upgrade can be rolled back (exit)" 0 $?
if grep -q 'Rollback  SAFE' "$WORK/2.1-back.txt"; then
  printf '  ok    it says the rollback is safe
'
else
  FAILURES=$((FAILURES + 1)); printf '  FAIL  no "Rollback  SAFE"
'; cat "$WORK/2.1-back.txt"
fi

# 3.0 moves the data to a layout 1.0 refuses to start on. The upgrade itself
# works; what it cannot do is be undone.
rehearse 3.0-back 3.0 --rollback
expect "reported rollback does not change the verdict (exit)" 0 $?
if grep -q 'Rollback  UNSAFE' "$WORK/3.0-back.txt"; then
  printf '  ok    it says the rollback is unsafe
'
else
  FAILURES=$((FAILURES + 1)); printf '  FAIL  no "Rollback  UNSAFE"
'; cat "$WORK/3.0-back.txt"
  tail -20 "$WORK/3.0-back.log"
fi

rehearse 3.0-required 3.0 --rollback=require
expect "a required rollback that is unsafe fails" 1 $?

expect "production is as it was" '{"count": 1200}' "$(visible)"

# Moving PostgreSQL to 18, and running the script that does it.
"$LIFEBOAT" --state-dir "$WORK/state" upgrade db --to postgres:18-alpine --yes --output "$WORK/demo/upgrade" \
  >"$WORK/pg.txt" 2>"$WORK/pg.log"
code=$?
expect "the database upgrade passes" 0 "$code"
[ "$code" = 0 ] || { cat "$WORK/pg.txt"; tail -20 "$WORK/pg.log"; }
bash "$WORK/demo/upgrade/upgrade.sh" --yes >"$WORK/pg-run.log" 2>&1
code=$?
expect "the upgrade script succeeds" 0 "$code"
[ "$code" = 0 ] || tail -30 "$WORK/pg-run.log"
# The script starts the application without waiting for it to answer.
docker compose -f compose.yaml -f upgrade/compose.upgrade.yaml up --detach --wait >/dev/null 2>&1
expect "every book survived the move" '{"count": 1200}' "$(docker compose -f compose.yaml \
  -f upgrade/compose.upgrade.yaml exec -T app wget -qO- http://127.0.0.1:8000/api/books)"

printf '\n=== demo: %d failed\n' "$FAILURES"
[ "$FAILURES" -eq 0 ]
