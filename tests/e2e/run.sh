#!/usr/bin/env bash
# End-to-end tests against a real Docker Engine.
#
# Creates a disposable "production" Compose project, rehearses synthetic
# upgrades against it, and after every scenario verifies that production is
# unchanged and that no Lifeboat resource is left behind.
#
# Run only on a disposable development host. Usage:
#   LIFEBOAT=/path/to/lifeboat tests/e2e/run.sh [scenario...]
set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
LIFEBOAT="${LIFEBOAT:?set LIFEBOAT to the lifeboat binary}"
PROJECT="lbe2e"
WORK="$(mktemp -d /tmp/lbe2e.XXXXXX)"
STATE="$WORK/state"
HOST_PID=""
CHECK_PID=""
FAILURES=0
PASSES=0
SECRET='e2e-pa$word-7f3a'

say() { printf '\n--- %s\n' "$*"; }
ok() { PASSES=$((PASSES + 1)); printf '  ok    %s\n' "$*"; }
bad() { FAILURES=$((FAILURES + 1)); printf '  FAIL  %s\n' "$*"; }
expect() { # description expected actual
  if [ "$2" = "$3" ]; then ok "$1 ($3)"; else bad "$1: expected '$2', got '$3'"; fi
}

compose() { docker compose -p "$PROJECT" -f "$WORK/stack/compose.yaml" "$@"; }

# Ctrl-C reaches every process in the terminal's group, so each cleanup step runs
# in its own session. Pressing it again cannot leave resources behind.
teardown() {
  trap '' INT TERM HUP
  [ -n "$HOST_PID" ] && kill "$HOST_PID" 2>/dev/null
  if [ -n "$CHECK_PID" ] && kill -0 "$CHECK_PID" 2>/dev/null; then
    kill -INT "$CHECK_PID"
    wait "$CHECK_PID" 2>/dev/null
  fi
  setsid --wait "$LIFEBOAT" --state-dir "$STATE" cleanup --all >/dev/null 2>&1
  setsid --wait docker compose -p "$PROJECT" -f "$WORK/stack/compose.yaml"     down --volumes --remove-orphans >/dev/null 2>&1
  [ "${KEEP_WORK:-}" = 1 ] || rm -rf "$WORK"
}

# Without this, an interrupted check would only end its own scenario.
interrupted() {
  printf '
interrupted: removing the test resources, please wait
' >&2
  exit 130
}
trap teardown EXIT
trap interrupted INT TERM HUP

lifeboat() {
  (cd "$WORK/stack" && "$LIFEBOAT" --state-dir "$STATE" --config lifeboat.toml "$@")
}

# Everything about production that a rehearsal must not change.
production_fingerprint() {
  for c in $(compose ps -aq | sort); do
    docker inspect "$c" --format '{{.Id}} {{.State.Status}} {{.State.StartedAt}} {{.RestartCount}} {{.Image}}'
  done
  compose exec -T db psql -U docs -d docs -Atc \
    "select count(*), md5(string_agg(id || title, ',' order by id)) from documents"
  compose exec -T db psql -U docs -d docs -Atc \
    "select string_agg(column_name, ',' order by column_name) from information_schema.columns where table_name='documents'"
  compose exec -T web sh -c 'find /media /uploads -type f -exec sha256sum {} + | sort'
  docker network ls --format '{{.Name}}' | grep -v '^lifeboat-' | sort
  docker volume ls --format '{{.Name}}' | grep -v '^lifeboat-' | grep "^${PROJECT}_" | sort
}

leftovers() {
  {
    docker ps -aq --filter label=io.lifeboat.managed=true
    docker network ls -q --filter label=io.lifeboat.managed=true
    docker volume ls -q --filter label=io.lifeboat.managed=true
  } | wc -l
}

check_invariants() {
  expect "no Lifeboat resources left" 0 "$(leftovers)"
  local now
  now="$(production_fingerprint)"
  if [ "$now" = "$BEFORE" ]; then
    ok "production unchanged"
  else
    bad "production changed:"
    diff <(printf '%s\n' "$BEFORE") <(printf '%s\n' "$now") | head -20
  fi
}

json() { python3 -c "import json,sys; d=json.load(open('$1')); print($2)"; }

# A FAIL for the wrong reason is a broken test, so each failing scenario names the
# evidence it must produce.
expect_finding() { # json-file regex
  if python3 - "$1" "$2" <<'PY'
import json, re, sys
report = json.load(open(sys.argv[1]))
text = chr(10).join(f"{f['kind']} | {f['title']} | {f['evidence']}"
                 for f in report["findings"] if f["blocking"])
print(text[:1500], file=sys.stderr)
sys.exit(0 if re.search(sys.argv[2], text) else 1)
PY
  then ok "blocking finding matches /$2/"; else bad "no blocking finding matches /$2/"; fi 2>"$WORK/findings.txt"
  sed 's/^/        /' "$WORK/findings.txt" | cut -c1-220
}

scenario() { # name candidate expected-verdict expected-exit [finding-regex...]
  say "scenario $1: web -> $2"
  local out="$WORK/$1.json" code
  printf '  running; live progress: %s
' "$WORK/$1.log"
  lifeboat check --candidate "web=$2" --yes --json >"$out" 2>"$WORK/$1.log"
  code=$?
  expect "exit code" "$4" "$code"
  expect "verdict" "$3" "$(json "$out" 'd["verdict"]' 2>/dev/null)"
  if [ "$code" != "$4" ]; then
    tail -25 "$WORK/$1.log"
    json "$out" 'd.get("summary"), [(f["title"], f["evidence"][:300]) for f in d.get("findings",[]) if f["blocking"]]' 2>/dev/null
  fi
  if grep -qF "$SECRET" "$out" "$STATE"/runs/*/report.html 2>/dev/null; then
    bad "a secret appears in a report"
  else
    ok "no secret in JSON or HTML reports"
  fi
  if grep -q "webhook: ESCAPED" "$out"; then
    bad "a rehearsal workload reached the outside"
    grep -o 'webhook: ESCAPED[^\\]*' "$out" | sort -u
  elif [ "$3" != BLOCKED ] && ! grep -q "webhook: blocked" "$out"; then
    bad "expected evidence that outbound calls were attempted and blocked"
  else
    ok "outbound calls blocked"
  fi
  local pattern
  for pattern in "${@:5}"; do expect_finding "$out" "$pattern"; done
  check_invariants
}

wanted() { [ ${#SELECTED[@]} -eq 0 ] || [[ " ${SELECTED[*]} " == *" $1 "* ]]; }
SELECTED=("$@")

say "preparing images and the disposable production deployment"
cp -r "$HERE/fixtures/stack" "$HERE/fixtures/docs-app" "$WORK/"
mkdir -p "$WORK/stack/uploads"
for v in 1.0 2.0 3.0 4.0 5.0 6.0; do
  docker build -q --build-arg "APP_VERSION=$v" -t "lbe2e-app:$v" "$WORK/docs-app" >/dev/null || exit 1
done

# A listener on the host: the thing a plain `--internal` network would expose.
# It must be reachable on every address for that test to mean anything, so it
# serves an empty directory: on a server with a public address there is nothing
# to read.
mkdir -p "$WORK/empty"
python3 -m http.server 18765 --bind 0.0.0.0 --directory "$WORK/empty" >/dev/null 2>&1 &
HOST_PID=$!
HOST_PROBE_IPS="$(ip -4 -o addr show scope global | awk '{split($4,a,"/"); print a[1]}' | paste -sd,)"
# Include the gateways Docker is likely to give new bridge networks.
HOST_PROBE_IPS="$HOST_PROBE_IPS,$(seq 17 31 | sed 's/.*/172.&.0.1/' | paste -sd,)"
export HOST_PROBE_IPS

compose down --volumes --remove-orphans >/dev/null 2>&1
compose up -d --wait --wait-timeout 180 >/dev/null 2>&1 || { compose logs | tail -40; exit 1; }
BEFORE="$(production_fingerprint)"

if wanted readonly; then
  say "read-only commands"
  lifeboat config validate >/dev/null && ok "config validate" || bad "config validate"
  lifeboat doctor >"$WORK/doctor.txt" 2>&1 && ok "doctor" || { bad "doctor"; cat "$WORK/doctor.txt"; }
  lifeboat inspect --json >"$WORK/inspect.json" 2>"$WORK/inspect.log" && ok "inspect" || { bad "inspect"; cat "$WORK/inspect.log"; }
  grep -qF "$SECRET" "$WORK/inspect.json" && bad "inspect leaks a secret" || ok "inspect prints no secret"
  lifeboat plan --candidate web=lbe2e-app:2.0 >"$WORK/plan.txt" 2>&1 && ok "plan" || { bad "plan"; cat "$WORK/plan.txt"; }
  lifeboat check --candidate web=lbe2e-app:2.0 </dev/null >/dev/null 2>&1
  expect "check without --yes and no terminal" 64 $?
  "$LIFEBOAT" --definitely-not-a-flag >/dev/null 2>&1
  expect "usage errors do not collide with verdict codes" 64 $?
  check_invariants
fi

wanted compatible && scenario compatible lbe2e-app:2.0 PASS 0
wanted hidden && scenario hidden lbe2e-app:3.0 FAIL 1   'regression \| .*documents \| baseline 500, candidate 432'
wanted rows && scenario rows lbe2e-app:4.0 FAIL 1   'rows lost from protected table public\.documents \| public\.documents: 500 → 450'   'document-rows: result \| baseline 500, candidate 450'
wanted crash-migration && scenario crash-migration lbe2e-app:5.0 FAIL 1   'regression \| web becomes ready'
wanted files && scenario files lbe2e-app:6.0 FAIL 1   'protected files are missing.*web:/media/originals/file-007\.txt'

# Starts a check in the background and waits until its log shows a line.
start_and_await() { # log-file pattern candidate
  (cd "$WORK/stack" && exec "$LIFEBOAT" --state-dir "$STATE" --config lifeboat.toml \
    check --candidate "web=$3" --yes >"$1.out" 2>"$1") &
  CHECK_PID=$!
  for _ in $(seq 1 600); do
    grep -q "$2" "$1" 2>/dev/null && return 0
    kill -0 "$CHECK_PID" 2>/dev/null || return 1
    sleep 0.2
  done
  return 1
}

latest_run() { "$LIFEBOAT" --state-dir "$STATE" runs list --json | python3 -c 'import json,sys; print(json.load(sys.stdin)[0]["run_id"])'; }

if wanted interrupt; then
  say "SIGINT during the rehearsal"
  if start_and_await "$WORK/int.log" "baseline: observing" lbe2e-app:2.0; then
    kill -INT "$CHECK_PID"
    wait "$CHECK_PID"
    expect "exit code" 4 $?
  else
    bad "the run never reached the baseline"
    tail -20 "$WORK/int.log"
  fi
  check_invariants
fi

if wanted kill-resume; then
  say "SIGKILL after the snapshot, then resume"
  if start_and_await "$WORK/kill.log" "baseline: observing" lbe2e-app:2.0; then
    kill -KILL "$CHECK_PID"
    wait "$CHECK_PID" 2>/dev/null
    [ "$(leftovers)" -gt 0 ] && ok "resources remain after SIGKILL" || bad "expected leftovers"
    RUN="$(latest_run)"
    lifeboat runs resume "$RUN" --json >"$WORK/resume.json" 2>"$WORK/resume.log"
    code=$?
    expect "resume exit code" 0 "$code"
    [ "$code" = 0 ] || tail -20 "$WORK/resume.log"
  else
    bad "the run never reached the baseline"
    tail -20 "$WORK/kill.log"
  fi
  check_invariants
fi

if wanted kill-cleanup; then
  say "SIGKILL during startup, then cleanup"
  if start_and_await "$WORK/kill2.log" "baseline: starting web" lbe2e-app:2.0; then
    kill -KILL "$CHECK_PID"
    wait "$CHECK_PID" 2>/dev/null
    lifeboat cleanup --all >"$WORK/cleanup.txt" 2>&1 && ok "cleanup --all" || { bad "cleanup"; cat "$WORK/cleanup.txt"; }
    lifeboat cleanup --all >/dev/null 2>&1 && ok "cleanup is repeatable" || bad "second cleanup"
    expect "no snapshot files remain" 0 "$(find "$STATE/runs" -name '*.dump' | wc -l)"
  else
    bad "the run never started web"
    tail -20 "$WORK/kill2.log"
  fi
  check_invariants
fi

if wanted foreign; then
  say "cleanup refuses resources it does not own"
  docker volume create --label io.lifeboat.managed=true lbe2e-foreign >/dev/null
  lifeboat cleanup --all >/dev/null 2>&1
  docker volume inspect lbe2e-foreign >/dev/null 2>&1 && ok "foreign volume kept" || bad "foreign volume deleted"
  docker volume rm lbe2e-foreign >/dev/null
fi

# A copy of the configuration with one edit, for scenarios that need it.
variant() { # name sed-expression
  sed "$2" "$WORK/stack/lifeboat.toml" >"$WORK/stack/lifeboat.$1.toml"
}
with_config() { # name args...
  local name="$1"
  shift
  (cd "$WORK/stack" && "$LIFEBOAT" --state-dir "$STATE" --config "lifeboat.$name.toml" "$@")
}

if wanted autodetect; then
  say "the running project is found without being named"
  variant auto '/^project = /d'
  with_config auto plan --candidate web=lbe2e-app:2.0 >"$WORK/auto.txt" 2>"$WORK/auto.log"
  expect "plan exit code" 0 $?
  grep -q "using project \"$PROJECT\"" "$WORK/auto.log" && ok "announced the detected project" ||
    { bad "no detection note"; cat "$WORK/auto.log"; }
  grep -q "database-not-running" "$WORK/auto.txt" && bad "used the wrong project" ||
    ok "found the production containers"
  check_invariants
fi

if wanted disk-full; then
  say "not enough disk space blocks before anything is copied"
  variant disk 's/^min_free_disk_mb = .*/min_free_disk_mb = 100000000/'
  with_config disk check --candidate web=lbe2e-app:2.0 --yes --json >"$WORK/disk.json" 2>"$WORK/disk.log"
  expect "exit code" 3 $?
  grep -q "not enough disk space" "$WORK/disk.json" && ok "explains the disk shortfall" ||
    { bad "unexpected reason"; tail -15 "$WORK/disk.log"; }
  grep -qE "copying (volume|bind)" "$WORK/disk.log" && bad "data was copied anyway" ||
    ok "nothing was copied"
  check_invariants
fi

if wanted parallel; then
  say "parallel strategy"
  variant parallel 's/^\[rehearsal\]$/[rehearsal]\nstrategy = "parallel"/'
  with_config parallel check --candidate web=lbe2e-app:3.0 --yes --json >"$WORK/par.json" 2>"$WORK/par.log"
  expect "exit code" 1 $?
  expect_finding "$WORK/par.json" 'regression \| .*documents \| baseline 500, candidate 432'
  expect "strategy recorded" parallel "$(json "$WORK/par.json" 'd["environment"]["strategy"]')"
  check_invariants
fi

if wanted concurrent; then
  say "a second run against the same deployment is refused"
  if start_and_await "$WORK/first.log" "baseline: observing" lbe2e-app:2.0; then
    lifeboat check --candidate web=lbe2e-app:2.0 --yes >"$WORK/second.txt" 2>&1
    expect "second run exit code" 3 $?
    grep -q "in use by another lifeboat process" "$WORK/second.txt" && ok "says why" ||
      { bad "unexpected message"; tail -5 "$WORK/second.txt"; }
    wait "$CHECK_PID"
    expect "first run is unaffected" 0 $?
  else
    bad "the first run never reached the baseline"
    tail -20 "$WORK/first.log"
  fi
  check_invariants
fi

if wanted disrupt-candidate; then
  say "something else stops the candidate containers mid-run"
  if start_and_await "$WORK/disrupt.log" "candidate: observing" lbe2e-app:2.0; then
    # Only this run's candidate containers, selected by Lifeboat's own labels.
    docker ps --filter label=io.lifeboat.managed=true --format '{{.Names}}' |
      grep -- '-candidate-' | xargs -r docker stop >/dev/null
    wait "$CHECK_PID"
    expect "blocked, not blamed on the upgrade" 3 $?
    grep -q "disrupted from outside the application" "$WORK/disrupt.log.out" &&
      ok "says the environment was disrupted" ||
      { bad "unexpected output"; tail -12 "$WORK/disrupt.log.out"; }
  else
    bad "the run never reached the candidate"
    tail -20 "$WORK/disrupt.log"
  fi
  check_invariants
fi

if wanted commands; then
  say "run management and report commands, including cancel from another process"
  if start_and_await "$WORK/cancel.log" "baseline: observing" lbe2e-app:2.0; then
    RUN="$(latest_run)"
    lifeboat runs cancel "$RUN" >"$WORK/cancel-cmd.txt" 2>&1
    expect "runs cancel" 0 $?
    wait "$CHECK_PID"
    expect "the cancelled run exits" 4 $?
    lifeboat runs show "$RUN" >"$WORK/show.txt" 2>&1 && grep -q CANCELLED "$WORK/show.txt" &&
      ok "runs show" || { bad "runs show"; cat "$WORK/show.txt"; }
    for format in terminal json html junit; do
      lifeboat report "$RUN" --format "$format" --output "$WORK/out.$format" >/dev/null 2>&1 &&
        [ -s "$WORK/out.$format" ] && ok "report --format $format" || bad "report --format $format"
    done
    lifeboat cleanup "$RUN" >/dev/null 2>&1 && ok "cleanup <run>" || bad "cleanup <run>"
    lifeboat runs list | grep -q "$RUN" && ok "runs list" || bad "runs list"
    expect "no file in the state directory is readable by other users" "" \
      "$(find "$STATE/runs" -type f -perm /077 -printf '%f ' )"
    lifeboat adapters list >/dev/null 2>&1 && ok "adapters list" || bad "adapters list"
    lifeboat completions bash >/dev/null 2>&1 && ok "completions" || bad "completions"
    (cd "$WORK/stack" && "$LIFEBOAT" --state-dir "$STATE" --config "$WORK/new.toml" init) >/dev/null 2>"$WORK/init.log" &&
      grep -q "^project = \"$PROJECT\"" "$WORK/new.toml" &&
      ok "init fills in the running project" || { bad "init"; cat "$WORK/init.log"; }
  else
    bad "the run never reached the baseline"
    tail -20 "$WORK/cancel.log"
  fi
  check_invariants
fi

# Another session holds a table, as a schema migration would, so that the export
# is still running when the rehearsal is stopped.
hold_table() {
  compose exec -T -d -e PGAPPNAME=e2e-lock db psql -U docs -d docs -c \
    "begin; lock table documents in access exclusive mode; select pg_sleep(600)"
  for _ in $(seq 1 50); do
    [ "$(sql "select count(*) from pg_locks where mode = 'AccessExclusiveLock' and granted and relation = 'documents'::regclass")" = 1 ] && return 0
    sleep 0.2
  done
  bad "could not lock the table"
}
release_table() {
  sql "select pg_terminate_backend(pid) from pg_stat_activity where application_name = 'e2e-lock'" >/dev/null
}
sql() { compose exec -T db psql -U docs -d docs -Atc "$1"; }
# Connections Lifeboat has open in the production database.
lifeboat_sessions() {
  sql "select count(*) from pg_stat_activity where application_name like 'lifeboat/%' or application_name like 'pg_dump%'"
}
await_export() { # log-file
  start_and_await "$1" "exporting database docs of db" lbe2e-app:2.0 || return 1
  for _ in $(seq 1 100); do
    [ "$(lifeboat_sessions)" -ge 1 ] && return 0
    sleep 0.2
  done
  return 1
}

if wanted release-cancel; then
  say "cancelling during an export stops it in production"
  hold_table
  if await_export "$WORK/rc.log"; then
    ok "the export is waiting in production"
    kill -INT "$CHECK_PID"
    wait "$CHECK_PID"
    expect "exit code" 4 $?
    expect "no Lifeboat session left in production" 0 "$(lifeboat_sessions)"
  else
    bad "the export never started"
    tail -20 "$WORK/rc.log"
  fi
  release_table
  check_invariants
fi

if wanted release-kill; then
  say "cleanup stops an export left behind by a killed run"
  hold_table
  if await_export "$WORK/rk.log"; then
    kill -KILL "$CHECK_PID"
    wait "$CHECK_PID" 2>/dev/null
    expect "the export outlives the killed process" 1 "$(lifeboat_sessions)"
    lifeboat cleanup --all >"$WORK/rk-cleanup.txt" 2>&1 && ok "cleanup --all" ||
      { bad "cleanup"; cat "$WORK/rk-cleanup.txt"; }
    expect "no Lifeboat session left in production" 0 "$(lifeboat_sessions)"
  else
    bad "the export never started"
    tail -20 "$WORK/rk.log"
  fi
  release_table
  check_invariants
fi

if wanted lock-timeout; then
  say "an export gives up on a locked table instead of waiting"
  variant lock 's/^\[rehearsal\]$/[snapshot]\nlock_wait_timeout_secs = 3\n\n[rehearsal]/'
  hold_table
  (cd "$WORK/stack" && timeout 180 "$LIFEBOAT" --state-dir "$STATE" --config lifeboat.lock.toml \
    check --candidate web=lbe2e-app:2.0 --yes --json >"$WORK/lock.json" 2>"$WORK/lock.log")
  expect "exit code" 3 $?
  grep -q "gave up waiting for a table lock" "$WORK/lock.json" && ok "says a lock was in the way" ||
    { bad "unexpected reason"; tail -15 "$WORK/lock.log"; }
  expect "no Lifeboat session left in production" 0 "$(lifeboat_sessions)"
  release_table
  check_invariants
fi

if wanted upgrade; then
  say "database upgrade by export and restore, and its script"
  if LIFEBOAT="$LIFEBOAT" bash "$HERE/upgrade.sh"; then ok "upgrade scenarios"; else bad "upgrade scenarios"; fi
fi

# Last: it restarts the engine, which also stops the disposable production.
if wanted daemon-restart; then
  say "the Docker daemon restarts during a run"
  data_before="$(production_fingerprint | tail -n +3)"
  if start_and_await "$WORK/daemon.log" "baseline: observing" lbe2e-app:2.0; then
    if [ "$(id -u)" = 0 ]; then
      systemctl restart docker
    else
      sudo -n systemctl restart docker
    fi
    wait "$CHECK_PID"
    code=$?
    case "$code" in
    3 | 70) ok "the run failed closed ($code)" ;;
    *)
      bad "expected exit 3 or 70, got $code"
      tail -20 "$WORK/daemon.log"
      ;;
    esac
    compose up -d --wait --wait-timeout 180 >/dev/null 2>&1 || bad "production did not return"
    lifeboat cleanup --all >"$WORK/daemon-cleanup.txt" 2>&1 && ok "cleanup after restart" ||
      { bad "cleanup"; cat "$WORK/daemon-cleanup.txt"; }
    expect "no Lifeboat resources left" 0 "$(leftovers)"
    expect "no snapshot files remain" 0 "$(find "$STATE/runs" -name '*.dump' | wc -l)"
    # The restart changed start times; the data must be what it was, apart from
    # the file production itself rewrites when it starts.
    if [ "$(production_fingerprint | tail -n +3)" = "$data_before" ]; then
      ok "production data unchanged"
    else
      bad "production data changed"
    fi
    BEFORE="$(production_fingerprint)"
  else
    bad "the run never reached the baseline"
    tail -20 "$WORK/daemon.log"
  fi
fi

printf '\n=== end-to-end: %d checks passed, %d failed\n' "$PASSES" "$FAILURES"
[ "$FAILURES" -eq 0 ]
