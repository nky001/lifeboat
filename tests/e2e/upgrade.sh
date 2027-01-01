#!/usr/bin/env bash
# End-to-end tests of `lifeboat upgrade` against a real Docker Engine: the
# rehearsal, and the script it writes, run against a disposable "production".
#
# Run only on a disposable development host. Usage:
#   LIFEBOAT=/path/to/lifeboat tests/e2e/upgrade.sh
set -uo pipefail

LIFEBOAT="${LIFEBOAT:?set LIFEBOAT to the lifeboat binary}"
PROJECT="lbup"
WORK="$(mktemp -d /tmp/lbup.XXXXXX)"
STATE="$WORK/state"
FAILURES=0
PASSES=0
CLIENT=""

say() { printf '\n--- %s\n' "$*"; }
ok() { PASSES=$((PASSES + 1)); printf '  ok    %s\n' "$*"; }
bad() { FAILURES=$((FAILURES + 1)); printf '  FAIL  %s\n' "$*"; }
expect() { # description expected actual
  if [ "$2" = "$3" ]; then ok "$1 ($3)"; else bad "$1: expected '$2', got '$3'"; fi
}
says() { # description file pattern
  if grep -qE "$3" "$2"; then ok "$1"; else bad "$1"; tail -15 "$2"; fi
}

compose() { docker compose -p "$PROJECT" -f "$WORK/stack/compose.yaml" "$@"; }

teardown() {
  trap '' INT TERM HUP
  [ -n "$CLIENT" ] && docker rm --force "$CLIENT" >/dev/null 2>&1
  "$LIFEBOAT" --state-dir "$STATE" cleanup --all >/dev/null 2>&1
  compose down --volumes --remove-orphans >/dev/null 2>&1
  docker volume ls --quiet --filter "name=^${PROJECT}_" | xargs -r docker volume rm >/dev/null 2>&1
  [ "${KEEP_WORK:-}" = 1 ] || rm -r "$WORK"
}
trap teardown EXIT
trap 'exit 130' INT TERM HUP

query() { # database sql
  compose exec -T db psql -X -At -U app -d "$1" -c "$2"
}

# What a user would lose: rows in both databases, and who owns the second one.
data() {
  query shop "select count(*), sum(id) from orders"
  query "Second DB" "select count(*) from notes"
  query postgres "select pg_get_userbyid(datdba) from pg_database where datname = 'Second DB'"
}

wait_for_db() {
  for _ in $(seq 90); do
    compose exec -T db pg_isready -h 127.0.0.1 -U app >/dev/null 2>&1 && return 0
    sleep 1
  done
  return 1
}

upgrade() { # log-name output-dir
  (cd "$WORK/stack" && "$LIFEBOAT" --state-dir "$STATE" upgrade db --to postgres:18-alpine \
    --yes --output "$2" >"$WORK/$1.log" 2>&1)
}

say "preparing the disposable production deployment"
mkdir -p "$WORK/stack" "$WORK/image"
# An extension that only the current image has.
cat >"$WORK/image/Dockerfile" <<'EOF'
FROM postgres:16-alpine
RUN d=/usr/local/share/postgresql/extension \
 && printf "default_version = '1.0'\n" >$d/lbdemo.control \
 && echo 'create function lbdemo() returns int language sql as $$ select 1 $$;' >$d/lbdemo--1.0.sql
EOF
docker build -q -t lbup-postgres:16 "$WORK/image" >/dev/null || exit 1
docker pull -q postgres:18-alpine >/dev/null || exit 1
# Also run as a client and tagged over the custom image below, so it must be local.
docker pull -q postgres:16-alpine >/dev/null || exit 1

cat >"$WORK/stack/init.sql" <<'EOF'
create table orders(id serial primary key, item text);
insert into orders(item) select 'item ' || g from generate_series(1, 2000) g;
create role reporter login password 'reporter-demo';
grant select on orders to reporter;
create table pings(id serial primary key);
create database "Second DB" owner reporter;
\connect "Second DB"
create table notes(body text);
insert into notes select 'note' from generate_series(1, 30);
EOF
cat >"$WORK/stack/compose.yaml" <<'EOF'
services:
  db:
    image: lbup-postgres:16
    environment:
      POSTGRES_USER: app
      POSTGRES_PASSWORD: demo-only-password
      POSTGRES_DB: shop
    volumes:
      - data:/var/lib/postgresql/data
      - ./init.sql:/docker-entrypoint-initdb.d/init.sql:ro
  web:
    image: alpine:3
    command: ["sleep", "infinity"]
    stop_grace_period: 1s
    depends_on: [db]
volumes:
  data:
EOF
cat >"$WORK/stack/lifeboat.toml" <<'EOF'
version = 1

[deployment]
project = "lbup"

# A custom image is not recognised by name.
[services.db]
role = "postgres"

[rehearsal]
startup_timeout_secs = 180
stability_window_secs = 5

[resources]
memory_mb_per_service = 256
min_free_disk_mb = 512
EOF
compose up -d >/dev/null 2>&1
wait_for_db || { echo "production did not start"; exit 1; }
BEFORE="$(data)"

say "an extension the new image lacks is found before production is touched"
query shop "create extension lbdemo" >/dev/null
upgrade missing "$WORK/missing-out"
expect "exit code" 1 $?
says "names the extension" "$WORK/missing.log" "lbdemo"
expect "no script is written" no "$([ -e "$WORK/missing-out/upgrade.sh" ] && echo yes || echo no)"
query shop "drop extension lbdemo" >/dev/null

say "a passing rehearsal writes the script"
upgrade first "$WORK/first"
expect "exit code" 0 $?
expect "script written" yes "$([ -x "$WORK/first/upgrade.sh" ] && echo yes || echo no)"
says "counts the rows" "$WORK/first.log" "2030 row\(s\)"
if grep -rq demo-only-password "$WORK/first"; then
  bad "the script holds a password"
else
  ok "no password in the script or override"
fi

say "a restore that fails brings the old stack back"
query shop "create extension lbdemo" >/dev/null
bash "$WORK/first/upgrade.sh" --yes >"$WORK/broken.log" 2>&1
expect "exit code" 1 $?
says "says what failed" "$WORK/broken.log" "lbdemo"
says "brings the old stack back" "$WORK/broken.log" "old stack is running"
wait_for_db
expect "data unchanged" "$BEFORE" "$(data)"
expect "old version is back" 16 "$(query shop "show server_version" | cut -d. -f1)"
# The move happens without a network, so the network has to come back too.
expect "reachable by other containers again" 0 "$(docker run --rm --network "${PROJECT}_default" \
  postgres:16-alpine pg_isready -q -h db -U app; echo $?)"
query shop "drop extension lbdemo" >/dev/null
bash "$WORK/first/upgrade.sh" --yes >"$WORK/again.log" 2>&1
expect "leftover volume is not reused" 1 $?
says "says why" "$WORK/again.log" "already exists"

say "an image tag that moved since the database started is refused"
docker tag lbup-postgres:16 lbup-postgres:kept
docker tag postgres:16-alpine lbup-postgres:16
# Answering "no" keeps this from upgrading if the check is ever lost.
echo no | bash "$WORK/first/upgrade.sh" >"$WORK/moved.log" 2>&1
expect "exit code" 1 $?
says "says why" "$WORK/moved.log" "has moved"
docker tag lbup-postgres:kept lbup-postgres:16
docker image rm lbup-postgres:kept >/dev/null

say "the upgrade, while a client outside the project keeps writing"
upgrade second "$WORK/second"
expect "rehearsal exit code" 0 $?
CLIENT="$(docker run -d --network "${PROJECT}_default" -e PGPASSWORD=demo-only-password postgres:16-alpine \
  sh -c 'while true; do psql -h db -U app -d shop -qAt -c "insert into pings default values returning id" 2>/dev/null; sleep 0.2; done')"
sleep 3
bash "$WORK/second/upgrade.sh" --yes >"$WORK/run.log" 2>&1
code=$?
expect "script exit code" 0 "$code"
[ "$code" = 0 ] || tail -30 "$WORK/run.log"
wait_for_db
docker stop -t 1 "$CLIENT" >/dev/null
acknowledged="$(docker logs "$CLIENT" 2>/dev/null | grep -c '^[0-9]')"
docker rm "$CLIENT" >/dev/null
CLIENT=""
stored="$(query shop "select count(*) from pings")"
if [ "$acknowledged" -gt 0 ] && [ "$stored" -ge "$acknowledged" ]; then
  ok "no acknowledged write is lost ($stored stored, $acknowledged acknowledged)"
else
  bad "writes were lost: $stored stored, $acknowledged acknowledged"
fi
expect "new version" 18 "$(docker compose -p "$PROJECT" -f "$WORK/stack/compose.yaml" -f "$WORK/second/compose.upgrade.yaml" \
  exec -T db psql -X -At -U app -d shop -c "show server_version" | cut -d. -f1)"
expect "same data" "$BEFORE" "$(data)"
expect "application running" running "$(docker inspect --format '{{.State.Status}}' "$(compose ps -q web)")"
expect "old data untouched" 16 "$(docker run --rm -v "${PROJECT}_data:/old:ro" alpine:3 cat /old/PG_VERSION)"
bash "$WORK/second/upgrade.sh" --yes >"$WORK/repeat.log" 2>&1
expect "a second run is refused" 1 $?

expect "no Lifeboat resources left" 0 "$({
  docker ps -aq --filter label=io.lifeboat.managed=true
  docker network ls -q --filter label=io.lifeboat.managed=true
  docker volume ls -q --filter label=io.lifeboat.managed=true
} | wc -l)"

printf '\n=== upgrade end-to-end: %d checks passed, %d failed\n' "$PASSES" "$FAILURES"
[ "$FAILURES" -eq 0 ]
