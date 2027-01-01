# Upgrading PostgreSQL

`lifeboat upgrade` rehearses a PostgreSQL upgrade on a copy of your data. When
the rehearsal passes, it writes a script that performs the same steps on your
real stack.

```sh
lifeboat upgrade db --to postgres:18-alpine
```

`db` is the Compose service that runs PostgreSQL. Use it for a new major
version, or to switch to a different PostgreSQL image.

## Why not just change the tag

A new major version cannot read the old data files, so the server refuses to
start. The usual answer is to export the database and restore it into the new
version, and several things catch people out on the way:

- From version 18, the official image expects its volume at
  `/var/lib/postgresql`, not `/var/lib/postgresql/data`.
- Extensions your database uses may be missing from the new image.
- Restoring only the tables loses database owners, per-database settings and
  roles.
- First-boot scripts run again on an empty data directory and collide with the
  restore.

Lifeboat handles the first, third and fourth, and the rehearsal finds the second
before you have stopped anything.

## What happens

### 1. The rehearsal

Production is only read. Lifeboat exports every database and the roles, then
builds two sealed copies of your stack. In the copy on the new version, it
restores the export into empty storage using the same commands the script will
run, and starts your application against it.

It then compares, database by database: owner and encoding, roles, extensions,
the exact row count of every table and the position of every sequence. Any
difference is a `FAIL`. Your own [checks](CONFIGURATION.md) run too.

This is the result for the [demo app](../examples/demo/README.md):

```text
PASS  run 20270101201116-b916c0  project lifeboat-demo
All 7 mandatory checks passed. This covers only what is listed under verification coverage and does not prove the upgrade safe.

Upgrade
  db: postgres:16-alpine -> postgres:18-alpine

Database moved by export and restore
  2 database(s), 1 table(s), 1200 row(s) after the move
  export 1 s on production · restore 4 s and start 3 s on the copy
```

The times are for a very small database. Yours are the useful ones: export is
measured on your server, and restore and start on the copy, which runs under
the [resource limits](CONFIGURATION.md) of a rehearsal and is often slower than
the real thing.

### 2. The script

A `PASS` writes `upgrade.sh` and `compose.upgrade.yaml` to the run directory.
Add `--output <dir>` to also copy them somewhere of your choice. No other
verdict writes them.

Read the script. It is short, and it holds no passwords.

### 3. The upgrade

On the same host, when you are ready for the downtime:

```sh
bash upgrade.sh
```

Before changing anything, it refuses to continue if:

- a local image is not the one that was rehearsed,
- the database no longer runs the image that was rehearsed, or your Compose
  files changed since it started,
- the new volume already exists,
- Docker Compose is older than 2.24.4, or bash is older than 4.4.

Then it asks you to type `upgrade`, and:

1. stops the application, and restarts the database with no network, so that no
   client, inside or outside the project, can write to it until the move is over,
2. exports the roles and every database, and records what they hold,
3. starts the new version on a new, empty volume and restores into it,
4. compares the new data with the old,
5. starts your stack.

If any step before the last one fails, the old stack is started again on its old
data. Once the application has started on the new version, going back is your
decision, because the application may already have written something.

Downtime is roughly the export, the restore and the start, plus the time to
count the rows twice.

## After the upgrade

Your Compose file still describes the old version. **A plain
`docker compose up` would start the old database on the old data.** The script
ends by printing the lines to change. For the demo they are:

```yaml
services:
  db:
    image: postgres:18-alpine
    volumes:
      - lifeboat-demo_books-pg18-b916c0:/var/lib/postgresql
volumes:
  lifeboat-demo_books-pg18-b916c0:
    external: true
```

Keep the service's other settings. If it mounted configuration files or
first-boot scripts, keep those lines too.

The old volume is left exactly as it was. Keep it until you are sure, and keep
your backups.

## Going back

Before you edit your Compose file, going back is:

```sh
docker compose up --detach
```

That starts the old version on the old data. **Anything written after the
upgrade is not in it.**

## Limits

- PostgreSQL only, moved by export and restore. `pg_upgrade` and replication are
  not used.
- The data directory must be exactly one writable named volume or bind mount.
- Custom tablespaces are not supported. The rehearsal fails on them.
- Options on the database's mounts other than read-only, such as SELinux labels,
  are not copied into the override.
- Clients outside the Compose project are cut off while the database is moved,
  and their writes fail until it is back. A client that reaches the database
  through a shared socket volume must be stopped by you; the script refuses while
  one is connected.
- Change configuration separately. An upgrade with environment changes is
  refused.
- You need disk space for a second copy of the database and for the export.
- A custom image that Lifeboat does not recognise as PostgreSQL needs
  `role = "postgres"` under `[services.db]` in `lifeboat.toml`.
- A `PASS` does not replace a backup.
