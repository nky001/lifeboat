# Lifeboat

Try an upgrade on a copy of your own data before you run it for real.

Lifeboat takes a running Docker Compose application, copies its database and
files, and starts two private copies of it: one on your current version and one
on the version you want. Then it compares them and tells you what the upgrade
broke. Your live application is only ever read.

[![CI](https://github.com/nky001/lifeboat/actions/workflows/ci.yml/badge.svg)](https://github.com/nky001/lifeboat/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/nky001/lifeboat)](https://github.com/nky001/lifeboat/releases)

**[Documentation](https://lifeboat.niti.life)** · **[Install](docs/INSTALL.md)** · **[Try the five-minute demo](examples/demo/README.md)** · **[Use it in production](docs/PRODUCTION.md)**

---

- [The problem](#the-problem)
- [What a result looks like](#what-a-result-looks-like)
- [Where it fits](#where-it-fits)
- [Getting started](#getting-started)
- [Teaching it what "working" means](#teaching-it-what-working-means)
- [Can you go back?](#can-you-go-back)
- [Running it as part of your process](#running-it-as-part-of-your-process)
- [Using it from AI agents](#using-it-from-ai-agents)
- [How it works](#how-it-works)
- [Why it is safe to point at a live system](#why-it-is-safe-to-point-at-a-live-system)
- [What it cannot do](#what-it-cannot-do)

## The problem

Upgrading a stateless service is easy: if the new version misbehaves, you deploy
the old image again.

Applications that keep data do not work like that. On first start, the new
version usually migrates your database. Once it has, the old version may not be
able to read it, so going back means restoring a backup and losing whatever
happened since.

The usual safety nets miss this:

- **Health checks** tell you a process is answering. They say nothing about
  whether your 12,000 documents are still there.
- **Release notes** describe the general case. Your database has your own history
  in it: versions you skipped, settings you changed, data nobody anticipated.
- **A staging environment** drifts away from production, usually holds little or
  fake data, and unless it is carefully fenced off, can still send real email or
  call real payment and webhook endpoints.

The only convincing test is running the upgrade against your data, somewhere it
cannot do harm. Doing that by hand means dumping the database, copying volumes,
rewriting the Compose file, cutting off the network and then remembering what to
compare. Lifeboat does that work and records the evidence.

## What a result looks like

This is output from rehearsing Paperless-ngx 2.18.4 straight to 3.5.1, trimmed
for length:

```text
FAIL  run 20261127193809-5699e3  project lbpl
4 blocking problem(s) were observed. First: webserver becomes ready and stays
ready — passed before, fails after.

Upgrade
  webserver: ghcr.io/paperless-ngx/paperless-ngx:2.18.4 -> ghcr.io/paperless-ngx/paperless-ngx:3.5.1

Blocking findings
  [Regression] webserver becomes ready and stays ready — passed before, fails after
      candidate: stopped with exit code 1 after 3 restarts
  [Regression] GET webserver:8000/api/documents/?page_size=1 — passed before, fails after
  ...

For review (does not affect the verdict)
  [Documented requirement] Paperless-ngx: documented upgrade path
      Upgrading to v3 is only supported from 2.20.15; upgrade to 2.20.15 first.

Not verified
  - Row values: only schema and row counts are compared, not cell contents.
  - External services: all outbound traffic is blocked, so integrations are untested.

Production: only read. Nothing was stopped, upgraded or reconfigured.
```

The full report also includes the application's own log lines, which here say
`Cannot upgrade to Paperless-ngx v3 from this version`.

A crash is the easy case. The harder one is an upgrade where every container
stays healthy and something is still wrong. With one check that counts documents
through the application's API, Lifeboat reports it like this (from the bundled
test application, whose faults are injected on purpose):

```text
FAIL
  [Regression] GET web:8000/api/documents: documents
      baseline 500, candidate 432 (rule: NotDecreased)
```

The database still holds all 500 rows. Users can see 432 of them.

### Tried against real releases

These were run against the published images, using small synthetic libraries:

| Upgrade | Result | What was found |
|---|---|---|
| Paperless-ngx 2.20.15 → 3.5.1 without `PAPERLESS_SECRET_KEY` | FAIL | `PAPERLESS_SECRET_KEY is not set` |
| Paperless-ngx 2.18.4 → 3.5.1 | FAIL | `Cannot upgrade to Paperless-ngx v3 from this version` |
| Immich 1.131.3 → 1.137.0 | FAIL | `Migrations failed: Invalid upgrade path` |
| Paperless-ngx 2.20.15 → 3.5.1 with the new settings | PASS | All documents still reachable |
| Immich 1.131.3 → 1.132.3 | PASS | All assets still reachable |

## Where it fits

**Before a major version of something you care about.** A photo library, a
document archive, a wiki. Rehearse in the evening and upgrade only if it passes.
If it fails, you learn what to fix, such as a missing setting or a required
stepping-stone version, while the real system keeps running.

**When an update bot opens a pull request.** Renovate or Dependabot will happily
propose `app:2.0`. A green test run says nothing about your data. Rehearse the
proposed image on the host first and attach the result to the pull request.

**When you run applications for other people.** Agencies and small IT teams often
run the same application for several clients, each with different data and
history. Rehearse each one before the maintenance window, and keep the HTML
report with the change ticket as a record of what was checked.

**When you are working out an upgrade plan.** Rehearsing the jump you want tells
you whether it works directly. If it does not, try the intermediate version the
vendor recommends. Each rehearsal starts from what production runs today.

## Getting started

### What you need

- A Linux host (x86-64 or ARM64) running **Docker Engine 28 or newer** with the
  Compose plugin. Older engines cannot isolate the test networks properly.
- Permission to use the Docker socket.
- Free disk for at least two copies of the application's data.
- PostgreSQL, if you want database checks.
- Enough memory to run a second copy of your application.

### Install

```sh
curl -fsSL https://raw.githubusercontent.com/nky001/lifeboat/main/scripts/install.sh | sh
lifeboat doctor
```

If you have Rust 1.92 or newer and a C compiler, you can instead build it from
[crates.io](https://crates.io/crates/lifeboat):

```sh
cargo install lifeboat --locked
```

The [installer](scripts/install.sh) checks the download before copying one file,
and never uses `sudo`. [docs/INSTALL.md](docs/INSTALL.md) covers installing by
hand, verifying where the download came from, building from source and removing
it.

**Not ready to point it at your own system?** The
[five-minute demo](examples/demo/README.md) creates a small app whose update
hides books from users while every health check stays green, and shows Lifeboat
catching it.

### Your first rehearsal

Run these in the directory that holds your Compose file.

```sh
lifeboat init
```

This writes `lifeboat.toml`. If your stack is running, the project name is filled
in for you and your services are listed as commented examples.

```sh
lifeboat plan --candidate app=registry.example.com/app:2.0
```

`plan` changes nothing. It shows what would be copied, which settings make a
rehearsal unsafe, how consistent the copy will be, and any requirements the
vendor documents for that version. If it says no, it says why and what to do.

```sh
lifeboat check --candidate app=registry.example.com/app:2.0
```

`check` asks for confirmation, then runs the rehearsal. It runs `pg_dump` against
your live database, which adds some load, so pick a quiet time.

```sh
lifeboat report --format html --output report.html
```

The HTML report is a single file that works offline.

## Teaching it what "working" means

Out of the box, Lifeboat checks that containers start and stay up, that logs show
no known fatal errors, and that every PostgreSQL table can still be read. It
compares the schema and row counts.

It cannot know what your application is *for*. That is the part you add, and it
is where most of the value is. Three kinds of check cover most needs.

**Data that must survive.** Losing rows here is a failure. Changes in other
tables, such as sessions and job queues, are only listed for review.

```toml
[database]
protected_tables = ["public.documents"]
```

**Files that must not disappear or change.**

```toml
[files]
protected = ["app:/data/originals"]
ignored = ["app:/data/cache"]
```

**Things users must still be able to do.** Requests are sent from inside the test
network, and numbers can be compared between versions.

```toml
[[checks.http]]
id = "documents-visible"
service = "app"
port = 8000
path = "/api/documents?page_size=1"
headers_from_env = { Authorization = "APP_API_AUTH" }   # keeps tokens out of the file
measure = [{ name = "documents", pointer = "/count", rule = "not_decreased" }]

[[checks.sql]]
id = "orphaned-documents"
service = "db"
query = "select count(*) from documents where owner_id is null"
compare = "not_increased"
```

A SQL check is a single `SELECT` or `WITH` query. A good way to start is to ask: *what would make me roll this upgrade back?* Write
that down as a check. Usually it is a count of the things users care about.

All options are in [docs/CONFIGURATION.md](docs/CONFIGURATION.md). There are
built-in adapters for Paperless-ngx and Immich, and you can
[write your own](docs/ADAPTERS.md).

## Can you go back?

An upgrade that passes can still be one-way. With `--rollback`, Lifeboat also
starts your **old** version on the data the new version left behind, and reports
whether going back is `SAFE`, `UNSAFE` or `UNVERIFIED` before you commit:

```sh
lifeboat check --candidate app=example/app:2.0 --rollback          # advice
lifeboat check --candidate app=example/app:2.0 --rollback=require  # fail on it
```

An `UNSAFE` result does not mean "do not upgrade". It means "take a backup you
have restored before, because there is no way back without one". See
[Rehearsing the way back](docs/ROLLBACK.md).

## Running it as part of your process

### Reading the result

| Verdict | Exit code | What to do |
|---|---|---|
| `PASS` | 0 | Every required check passed. Read what was *not* checked, then upgrade with a backup |
| `FAIL` | 1 | Do not upgrade. The report says what broke |
| `INCONCLUSIVE` | 2 | There is not enough evidence, for example a check that already fails today |
| `BLOCKED` | 3 | The rehearsal could not run safely. The message says why |
| `CANCELLED` | 4 | It was interrupted |

Usage errors exit with 64 and internal errors with 70, so a script can tell a
broken command from a result.

A `PASS` means the listed checks passed. It is not a promise that the upgrade is
safe, and it does not replace a backup.

### From CI

Lifeboat has to run on the machine that runs your application, because that is
where the data is. With GitHub Actions, that means a self-hosted runner on that
host and a job you start by hand:

```yaml
name: Rehearse upgrade
on:
  workflow_dispatch:
    inputs:
      image:
        description: New image for the app service
        required: true

jobs:
  rehearse:
    runs-on: [self-hosted, app-host]
    steps:
      - name: Rehearse against a copy of the live stack
        working-directory: /srv/myapp          # the deployment's own directory
        env:
          IMAGE: ${{ inputs.image }}
        run: lifeboat check --yes --json --candidate "app=$IMAGE" > "$GITHUB_WORKSPACE/rehearsal.json"

      - uses: actions/upload-artifact@v4
        if: always()
        with:
          name: rehearsal
          path: rehearsal.json
```

Two things matter here. Run it from the deployment's own directory, so relative
paths in the Compose file point at the real data. And never let untrusted pull
requests run on a self-hosted runner that can reach your Docker socket, which is
why the example is started by hand.

A JUnit XML file is written next to every report. It is only green when the
verdict is `PASS`.

### When something is interrupted

```sh
lifeboat runs list
lifeboat runs resume <run>     # continue from a completed copy
lifeboat runs cancel <run>     # stop a run from another terminal
lifeboat cleanup <run>         # or: lifeboat cleanup --all
```

If a run was killed, or you pressed Ctrl+C twice, run `lifeboat cleanup --all`
straight away: a database export may still be running.
[More](docs/PRODUCTION.md#cancelling-and-recovering).

## Using it from AI agents

`lifeboat mcp` is a [Model Context Protocol](https://modelcontextprotocol.io)
server, so an agent can inspect a deployment, plan an upgrade, start a rehearsal
and read the verdict through nine validated tools. Starting a rehearsal, the one
step that reads production, needs explicit confirmation, and the run keeps going
if the agent disconnects. `lifeboat report --format summary` gives scripts the
same compact JSON digest. See [Using Lifeboat over MCP](docs/MCP.md).

## How it works

```mermaid
flowchart LR
    prod[(Your live app)] -- read only --> copy[Snapshot<br/>pg_dump + file copy]
    copy --> a[Isolated copy<br/>current version]
    copy --> b[Isolated copy<br/>new version]
    a --> diff{Compare}
    b --> diff
    diff --> report[Verdict and evidence]
```

1. **Look.** Resolve your Compose project and find the exact images that are
   running now, which may differ from what the tags point to today.
2. **Check it is safe.** Privileged containers, host networking, device access
   and similar settings stop the run before anything is created.
3. **Copy.** Export PostgreSQL with `pg_dump`. Copy volumes and bind mounts
   through read-only mounts, then hash them.
4. **Fence.** Give each copy its own network with no route out, and test that
   from inside before your application starts.
5. **Run both.** Both versions start from the same snapshot.
6. **Compare** containers, logs, database, files, API responses and your checks.
7. **Clean up** everything that was created, including the copied data.

[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) explains the design and the
decisions behind it.

## Why it is safe to point at a live system

- **It does not change your production data.** No stopping, restarting,
  upgrading or reconfiguring. Volumes are mounted read-only. The only commands run
  inside a live container are `psql`, `pg_dump` and `pg_dumpall`, to read your
  database and, if a run is abandoned, to end Lifeboat's own database sessions.
- **It gets out of the way.** An export that has to wait for a lock gives up after
  a minute, and cancelling a run ends the export inside your database too.
- **The test copies cannot reach anything.** No internet, no email, no webhooks,
  and no services on the host. A plain Docker `--internal` network is
  [not enough for this](docs/ARCHITECTURE.md#network-isolation), so Lifeboat uses
  a stricter mode and refuses to continue if it cannot prove it works.
- **No ports are published** and the Docker socket is never given to your
  application.
- **It only deletes what it created,** proven by labels on each resource. A
  familiar-looking name is never enough.
- **Interrupting it is safe.** Every resource is recorded before it is created,
  so cleanup works even after the process is killed.
- **Known secrets are redacted** from reports and logs.

Containers share the host kernel, so this is not the isolation of a virtual
machine. Do not rehearse images you believe are hostile. Snapshots are real copies
of your data and stay on the same host until cleanup. The
[threat model](docs/THREAT_MODEL.md) sets all of this out.

## What it cannot do

Lifeboat is young. Its unit tests and its full end-to-end suite run in CI on both
x86-64 and ARM64, but it has not had an independent security audit, so read the
threat model before using it on systems that matter.

- It checks what you tell it to check, plus the basics. Other behaviour is
  untested, and every report says so.
- Applications that must reach an outside service in order to start cannot be
  rehearsed yet.
- HTTP checks do not support HTTPS or multi-step logins. Use an API token header.
- Rollback rehearsal covers PostgreSQL data only. Anything else is listed as not verified.
- It restores your database into a fresh server, so it cannot rehearse an
  **in-place** PostgreSQL major upgrade. A changed major version gives
  `INCONCLUSIVE`.
- MySQL, MariaDB and MongoDB are refused. SQLite and Redis files are copied, but
  without consistency guarantees.
- Files copied while your application is writing may not match the database
  exactly. Reports label this `best-effort`. For an exact copy, stop the
  application and leave the database running.
- Podman, Kubernetes and Windows hosts are not supported.

## Documentation

| | |
|---|---|
| [Install and remove](docs/INSTALL.md) | [Configuration](docs/CONFIGURATION.md) |
| [Running in production](docs/PRODUCTION.md) | [Five-minute demo](examples/demo/README.md) |
| [Use it as a Rust library](docs/LIBRARY.md) | [Changelog](CHANGELOG.md) |
| [Rehearsing the way back](docs/ROLLBACK.md) | [Using it over MCP](docs/MCP.md) |
| [Architecture](docs/ARCHITECTURE.md) | [Threat model](docs/THREAT_MODEL.md) |
| [Writing adapters](docs/ADAPTERS.md) | [Troubleshooting](docs/TROUBLESHOOTING.md) |
| [Contributing](CONTRIBUTING.md) | [Security policy](SECURITY.md) |

## License

[Apache-2.0](LICENSE)
