# Try it in five minutes

This demo creates a small pretend "production" app called Shelf, then rehearses
upgrades of it. It touches nothing else on your machine and publishes no ports.

Shelf 2.0 has a bug planted on purpose. It starts, passes its health check and
keeps every row in the database, but hundreds of books disappear from the
catalogue. Shelf 2.1 fixes it. Shelf 2.1 only adds to the database, so you can go
back from it. Shelf 3.0 rewrites the database in a way 1.0 cannot read, and the
last step shows how Lifeboat tells you that before you upgrade.

You need [Lifeboat installed](../../docs/INSTALL.md), Docker Engine 28 or newer
with the Compose plugin, and a copy of this repository. Run everything from this
directory.

## 1. Start the pretend production

```sh
cd examples/demo

for version in 1.0 2.0 2.1 3.0; do
  docker build --build-arg APP_VERSION=$version -t lifeboat-demo/shelf:$version app
done

docker compose up --detach --wait
docker compose exec app wget -qO- http://127.0.0.1:8000/api/books
```

The last command prints `{"count": 1200}`.

## 2. Rehearse the broken upgrade

```sh
lifeboat check --candidate app=lifeboat-demo/shelf:2.0
```

Answer `y`. After a minute or two you get **FAIL**, with the reason:

```text
[Regression] GET app:8000/api/books: books
    baseline 1200, candidate 836 (rule: NotDecreased)
```

Every container was healthy, and the database still has all its rows. Only a
check of what users can see shows the problem. Your pretend production still
runs 1.0:

```sh
docker compose exec app wget -qO- http://127.0.0.1:8000/api/books
```

## 3. Rehearse the fixed upgrade

```sh
lifeboat check --candidate app=lifeboat-demo/shelf:2.1
```

This one is **PASS**. Open the report in a browser if you like:

```sh
lifeboat report --format html --output report.html
```

## 4. Can you go back?

A passing upgrade can still be one-way. Add `--rollback` and Lifeboat also starts
the **old** version on the upgraded data:

```sh
lifeboat check --candidate app=lifeboat-demo/shelf:2.1 --rollback
```

Shelf 2.1 only adds a column, so the result includes `Rollback  SAFE`. Now try 3.0:

```sh
lifeboat check --candidate app=lifeboat-demo/shelf:3.0 --rollback
```

The upgrade itself passes, and the report says `Rollback  UNSAFE`: Shelf 1.0
cannot run on the data Shelf 3.0 leaves behind, so after upgrading, going back
would mean restoring a backup. By default this is advice and the exit code stays
0. With `--rollback=require` it becomes a failure (exit code 1). See
[Rehearsing the way back](../../docs/ROLLBACK.md).

## 5. Move the database to PostgreSQL 18

A new major version cannot read the old data files. `upgrade` rehearses moving
the data by export and restore, and writes the script that does it:

```sh
lifeboat upgrade db --to postgres:18-alpine --output upgrade
```

This one is **PASS**, with all 1,200 rows accounted for. Read the script, then
run it on your pretend production:

```sh
bash upgrade/upgrade.sh
docker compose -f compose.yaml -f upgrade/compose.upgrade.yaml exec db psql -U shelf -Atc "select version()"
```

The old data is still in its volume. [How upgrades work](../../docs/UPGRADE.md).

## 6. Remove the demo

```sh
lifeboat cleanup --all
docker compose down --volumes
docker volume ls -q --filter name=lifeboat-demo_ | xargs -r docker volume rm
docker image rm lifeboat-demo/shelf:1.0 lifeboat-demo/shelf:2.0 lifeboat-demo/shelf:2.1 lifeboat-demo/shelf:3.0
rm -f report.html
```

## What to copy into your own setup

Look at [lifeboat.toml](lifeboat.toml). The one line that mattered was a check
that counts what users can see. Next, read
[Running Lifeboat in production](../../docs/PRODUCTION.md).
