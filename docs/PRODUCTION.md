# Running Lifeboat in production

A rehearsal runs on the same host as the application it tests. It does not change
that application, but it does share its disk, memory, CPU and database. This page
is about doing that without surprises.

Lifeboat is young: version 0.x, with no independent security audit. Read the
[threat model](THREAT_MODEL.md) and decide whether that is acceptable for your
data.

## What it costs your live system

| Resource | What happens | What limits it |
|---|---|---|
| Database | `pg_dump` reads every database in each PostgreSQL service | It holds `ACCESS SHARE` locks, so schema changes wait until it finishes. If it cannot get a lock within `snapshot.lock_wait_timeout_secs` (60), the run stops as `BLOCKED` |
| Disk reads | Volumes and bind mounts are read in full | Skip large data the upgrade never touches with `rehearsal.skip_mounts` |
| Disk space | One snapshot plus one working copy; two with `strategy = "parallel"` | Checked before copying, keeping `resources.min_free_disk_mb` free |
| Memory and CPU | A second copy of your application runs, or two when parallel | Limits apply to **each container**, not to the total |

Run rehearsals when the system is quiet. Do not run them during your own backups
or migrations.

## Before the first run

1. **Try the [demo](../examples/demo/README.md)** so that you know what a run
   looks like.
2. **Have a backup you have restored before.** Lifeboat is not a backup tool.
3. Run `lifeboat doctor`, then `lifeboat plan --candidate app=IMAGE`. `plan`
   creates nothing. Read every line.
4. Check free memory. Each rehearsal container may use up to
   `resources.memory_mb_per_service` (1024 MB by default).
5. Add checks for what your users care about. Without them, a `PASS` only means
   that the application started and its data is still there. See
   [Configuration](CONFIGURATION.md).

## Where to run it

- Use a user that may use the Docker socket. That access is equivalent to root on
  the host, so treat the account that way.
- The state directory holds database dumps while a run is in progress, including
  password hashes. It is private to its user. Keep it on a local, ideally
  encrypted, disk, and leave it out of backups.
- Start long runs inside `tmux`, `screen` or `systemd-run`. If your SSH session
  drops, the run is cancelled and cleaned up. `nohup` does not prevent this.

```sh
sudo systemd-run --uid="$USER" --working-directory=/srv/myapp --unit=rehearsal \
  lifeboat check --yes --candidate app=registry.example.com/app:2.0
journalctl -u rehearsal -f
```

## Cancelling and recovering

Press Ctrl+C once, or run `lifeboat runs cancel <run>` from another terminal, and
let it finish. Lifeboat ends its own database sessions, removes what it created
and deletes the copied data. With `rehearsal.keep_on_failure`, the rehearsal and
its copy of your data are kept for you to inspect, but the database sessions are
still ended.

**If you press Ctrl+C twice, or the process is killed, it cannot do that
itself.** A database export it started keeps running inside your live database
container. Run this straight away:

```sh
lifeboat cleanup --all        # with the same --state-dir as the run
```

`cleanup` ends those sessions, then removes the rest. It exits with an error and
says what is left if it could not finish. Run it again after fixing the cause.
Do not delete the state directory first: it is the only record of what Lifeboat
created.

Lifeboat names its connections `lifeboat/<run>`. To look for yourself:

```sql
SELECT pid, application_name, state, wait_event_type
FROM pg_stat_activity WHERE application_name LIKE 'lifeboat/%';
```

To check for leftover Docker resources:

```sh
docker ps -a --filter label=io.lifeboat.managed=true
docker volume ls --filter label=io.lifeboat.managed=true
docker network ls --filter label=io.lifeboat.managed=true
```

## A safe upgrade routine

1. Rehearse the exact image you intend to deploy. Prefer a version or digest over
   a moving tag such as `latest`.
2. On `FAIL` or `INCONCLUSIVE`, stop. Fix the cause and rehearse again.
3. On `PASS`, read **Not verified** and **For review** in the report.
4. Back up.
5. Upgrade to that same image. The report records the ID of the image it tested;
   compare it with `docker image inspect --format '{{.Id}}' IMAGE`.
6. Check the application yourself, and keep the report with your change record.

## Automating it

Exit codes are stable, so scripts can act on them
([list](CONFIGURATION.md#exit-codes-stable-contract)). Treat everything except
`0` as "do not upgrade". Each run also writes `report.json`, `report.html` and
`junit.xml`.

Reports stay in the state directory until you delete them. They contain log lines
and check results from a copy of your data. Redaction covers the secrets Lifeboat
knows about, not personal data. Set `reporting.log_lines = 0` to store no logs.

Never let untrusted pull requests start a job that can reach your Docker socket.

## Updating or removing Lifeboat

Finish or clean up every run first (`lifeboat runs list`), then replace the
binary. See [Installing and removing](INSTALL.md).
