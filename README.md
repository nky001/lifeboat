<h1 align="center">Lifeboat</h1>

<p align="center"><strong>Rehearse the upgrade on a copy of your own data.<br>Then run it knowing what happens.</strong></p>

<p align="center">
  <a href="https://github.com/nky001/lifeboat/actions/workflows/ci.yml"><img src="https://github.com/nky001/lifeboat/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/nky001/lifeboat/releases"><img src="https://img.shields.io/github/v/release/nky001/lifeboat" alt="Release"></a>
  <a href="https://crates.io/crates/lifeboat"><img src="https://img.shields.io/crates/v/lifeboat" alt="crates.io"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="License: Apache-2.0"></a>
</p>

<p align="center">
  <a href="https://lifeboat.niti.life"><strong>Documentation</strong></a> ·
  <a href="docs/INSTALL.md"><strong>Install</strong></a> ·
  <a href="docs/UPGRADE.md"><strong>Upgrade PostgreSQL</strong></a> ·
  <a href="examples/demo/README.md"><strong>Five-minute demo</strong></a>
</p>

---

Lifeboat takes a running Docker Compose application, copies its database and
files into sealed test environments, and runs the new version against your real
data before you do. **Your live application is only read.**

| You want to | Run | You get |
|---|---|---|
| Update an application | `lifeboat check --candidate app=image:2.0` | A verdict, with evidence of what broke, and whether you could go back |
| Move PostgreSQL to a new version | `lifeboat upgrade db --to postgres:18-alpine` | The same, plus the script that performs the steps that just passed |

## Upgrade PostgreSQL with a script that has already run once

PostgreSQL 14 is out of support, and version 18 moved where its Docker image
keeps data. Lifeboat does the upgrade on a copy first:

```text
PASS  run 20270101201116-b916c0  project lifeboat-demo

Upgrade
  db: postgres:16-alpine -> postgres:18-alpine

Database moved by export and restore
  2 database(s), 1 table(s), 1200 row(s) after the move
  export 1 s on production · restore 4 s and start 3 s on the copy

Upgrade script: ./upgrade.sh
```

`upgrade.sh` stops your application, moves the data into a new volume, checks
that every database, role, table and row count matches, and starts the stack. It
never writes to the old data and deletes nothing. If a step fails before your
application starts, the old stack comes back.
[How it works](docs/UPGRADE.md).

## Catch what health checks miss

A crash is easy to notice. The dangerous upgrade is the one where every
container stays healthy and something is still wrong. With one check that counts
documents through the application's own API:

```text
FAIL
  [Regression] GET web:8000/api/documents: documents
      baseline 500, candidate 432 (rule: NotDecreased)
```

The database still holds all 500 rows. Users can see 432 of them. This is from
the bundled test application, whose faults are planted on purpose.

Run against published releases with small test libraries:

| Upgrade | Result | What was found |
|---|---|---|
| Paperless-ngx 2.20.15 → 3.5.1 without `PAPERLESS_SECRET_KEY` | FAIL | `PAPERLESS_SECRET_KEY is not set` |
| Paperless-ngx 2.18.4 → 3.5.1 | FAIL | `Cannot upgrade to Paperless-ngx v3 from this version` |
| Immich 1.131.3 → 1.137.0 | FAIL | `Migrations failed: Invalid upgrade path` |
| Paperless-ngx 2.20.15 → 3.5.1 with the new settings | PASS | All documents still reachable |
| Immich 1.131.3 → 1.132.3 | PASS | All assets still reachable |

## Get started

You need a Linux host (x86-64 or ARM64) with **Docker Engine 28 or newer** and
the Compose plugin, permission to use the Docker socket, and memory and disk for
a second copy of your application.

```sh
curl -fsSL https://raw.githubusercontent.com/nky001/lifeboat/main/scripts/install.sh | sh
lifeboat doctor
```

The [installer](scripts/install.sh) checks the download before copying one file,
and never uses `sudo`. Lifeboat is also a `.deb` and `.rpm` package, a container
image (`ghcr.io/nky001/lifeboat`), `npm install -g lifeboat-cli`,
`pipx install lifeboat-cli` and `cargo install lifeboat --locked`.
[All the ways to install, and how to verify them](docs/INSTALL.md).

Then, in the directory that holds your Compose file:

```sh
lifeboat init                                  # writes lifeboat.toml
lifeboat plan  --candidate app=example/app:2.0 # changes nothing; says what it would do
lifeboat check --candidate app=example/app:2.0 # asks first, then rehearses
lifeboat report --format html -o report.html   # one file, works offline
```

Not ready to point it at your own system? The
[five-minute demo](examples/demo/README.md) has a small app whose update hides
books from users while every health check stays green.

## Teach it what "working" means

Out of the box, Lifeboat checks that containers start and stay up, that logs
show no known fatal errors, and that the database's schema and row counts hold.
It cannot know what your application is *for*. That is the part you add:

```toml
[database]
protected_tables = ["public.documents"]      # losing rows here is a failure

[files]
protected = ["app:/data/originals"]          # files that must not disappear or change

[[checks.http]]                              # what users must still be able to do
id = "documents-visible"
service = "app"
port = 8000
path = "/api/documents?page_size=1"
headers_from_env = { Authorization = "APP_API_AUTH" }
measure = [{ name = "documents", pointer = "/count", rule = "not_decreased" }]
```

Ask yourself what would make you roll an upgrade back, and write that down. See
[Configuration](docs/CONFIGURATION.md). There are built-in adapters for
Paperless-ngx and Immich, and you can [write your own](docs/ADAPTERS.md).

## Know whether you can go back

Many upgrades migrate the database so that the old version can no longer read
it. With `--rollback`, Lifeboat also starts your **old** version on the upgraded
data and reports `SAFE`, `UNSAFE` or `UNVERIFIED` before you commit:

```sh
lifeboat check --candidate app=example/app:2.0 --rollback          # advice
lifeboat check --candidate app=example/app:2.0 --rollback=require  # fail on it
```

[Rehearsing the way back](docs/ROLLBACK.md).

## For teams

- **Change records.** Every run keeps a report with the exact image IDs, what
  was checked, what was *not* checked, and every operation performed on
  production, as HTML and JSON, with a JUnit file for pipelines.
- **Pipelines.** Each verdict has its own exit code, so a script can tell a
  broken command from a failed upgrade.

  | Verdict | Exit code | What to do |
  |---|---|---|
  | `PASS` | 0 | Read what was not checked, then upgrade with a backup |
  | `FAIL` | 1 | Do not upgrade. The report says what broke |
  | `INCONCLUSIVE` | 2 | There is not enough evidence |
  | `BLOCKED` | 3 | The rehearsal could not run safely |
  | `CANCELLED` | 4 | It was interrupted |

- **AI agents.** `lifeboat mcp` is a
  [Model Context Protocol](https://modelcontextprotocol.io) server. An agent can
  inspect, plan, rehearse and read results through validated tools, and cannot
  read production without explicit confirmation. [Using it over MCP](docs/MCP.md).
- **Your own tooling.** The checks are also [Rust crates](docs/LIBRARY.md).
- **Verifiable releases.** Downloads carry checksums and build provenance.

[Running in production](docs/PRODUCTION.md) covers the load a rehearsal adds,
automating it from CI, and recovering an interrupted run.

## How it works

```mermaid
flowchart LR
    prod[(Your live app)] -- read only --> copy[Snapshot<br/>pg_dump + file copy]
    copy --> a[Sealed copy<br/>current version]
    copy --> b[Sealed copy<br/>new version]
    a --> diff{Compare}
    b --> diff
    diff --> report[Verdict and evidence]
    diff -- PASS, for a database upgrade --> script[upgrade.sh]
```

Safe to point at a live system:

- **Production is only read.** Nothing is stopped, restarted or reconfigured,
  and volumes are mounted read-only.
- **The copies cannot reach anything.** No internet, email, webhooks or host
  services. A plain Docker `--internal` network is
  [not enough for this](docs/ARCHITECTURE.md#network-isolation), so Lifeboat uses
  a stricter mode and refuses to continue if it cannot prove it works.
- **It only deletes what it created,** proven by labels on each resource.
- **Interrupting it is safe.** `lifeboat cleanup` finishes the job, even after
  the process was killed.
- **Known secrets are redacted** from reports and logs.

The upgrade script is the one thing that changes your stack, and only when you
run it. [Architecture](docs/ARCHITECTURE.md) explains the design.

## What it cannot do

Lifeboat is young. Its unit and end-to-end tests run in CI on x86-64 and ARM64,
but it has **not had an independent security audit**, so read the
[threat model](docs/THREAT_MODEL.md) before using it on systems that matter.
Containers share the host kernel: do not rehearse images you believe are hostile.

- It checks what you tell it to, plus the basics. Every report lists what was
  not verified.
- PostgreSQL is the only database it rehearses. MySQL, MariaDB and MongoDB are
  refused. SQLite and Redis files are copied without consistency guarantees.
- A major version change through `check` is `INCONCLUSIVE`, because production
  would reuse its data directory. Use `upgrade` for that. `pg_upgrade` is not
  rehearsed.
- Applications that must reach an outside service to start cannot be rehearsed.
- HTTP checks do not support HTTPS or multi-step logins.
- Podman, Kubernetes and Windows hosts are not supported.

A `PASS` means the listed checks passed. It does not replace a backup.

## Documentation

| | |
|---|---|
| [Install and remove](docs/INSTALL.md) | [Configuration](docs/CONFIGURATION.md) |
| [Upgrading PostgreSQL](docs/UPGRADE.md) | [Five-minute demo](examples/demo/README.md) |
| [Rehearsing the way back](docs/ROLLBACK.md) | [Running in production](docs/PRODUCTION.md) |
| [Using it over MCP](docs/MCP.md) | [Use it as a Rust library](docs/LIBRARY.md) |
| [Architecture](docs/ARCHITECTURE.md) | [Threat model](docs/THREAT_MODEL.md) |
| [Writing adapters](docs/ADAPTERS.md) | [Troubleshooting](docs/TROUBLESHOOTING.md) |
| [Changelog](CHANGELOG.md) | [Contributing](CONTRIBUTING.md) and [security](SECURITY.md) |

## License

[Apache-2.0](LICENSE)
