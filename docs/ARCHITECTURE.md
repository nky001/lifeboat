# Architecture

## Shape

Ports and adapters. The core does no I/O. Docker sits behind one trait,
`ContainerRuntime`, and the engine only knows that trait. This lets the whole
pipeline, including crashes and cancellation, run in fast tests without Docker.

```mermaid
flowchart TD
    cli[lifeboat-cli<br/>arguments, wiring, output]
    engine[lifeboat-engine<br/>planning, capture, isolation, rehearsal, recovery]
    docker[lifeboat-docker<br/>Docker adapter]
    discovery[lifeboat-discovery<br/>Compose to model]
    report[lifeboat-report<br/>terminal, HTML, JUnit]
    verify[lifeboat-verify<br/>evidence and comparison]
    adapters[lifeboat-adapters<br/>application manifests]
    config[lifeboat-config<br/>lifeboat.toml]
    journal[lifeboat-journal<br/>SQLite and locks]
    core[lifeboat-core<br/>model, policy, lifecycle, verdict, runtime trait]

    cli --> engine & docker & discovery & report & journal & adapters & config
    engine --> verify & adapters & config & journal & core
    docker & discovery & report & verify & adapters & config & journal --> core
```

The engine does not depend on `lifeboat-docker`. Only the CLI joins them.

| Crate | Owns | Must not |
|---|---|---|
| `core` | Vocabulary, safety policy, state machine, verdict rules, runtime trait | perform I/O |
| `config` | Strict, versioned schema | fall back to permissive defaults |
| `discovery` | `docker compose config` to the model, finding the running project | re-implement Compose |
| `docker` | The runtime implementation | make policy decisions |
| `journal` | Durable state and locks | know about Docker |
| `verify` | Collecting evidence; pure comparison | create resources |
| `adapters` | Loading and matching manifests | run code on the host |
| `engine` | Orchestration and the only create and delete path | depend on a concrete runtime |
| `report` | Rendering | change a verdict |
| `cli` | Presentation and wiring | hold safety or verification logic |

## A run

1. **Plan.** Resolve Compose, attach the production containers, apply the safety
   policy, adapters and configuration. Nothing is created.
2. **Capture.** Size every source and check free disk. Export each PostgreSQL
   database and the roles by `exec` in the production database container. Copy
   each volume and bind path through a read-only mount, then hash it.
3. **Prepare.** Create the network, verify it, clone each snapshot volume and
   check that the clone matches the snapshot.
4. **Start** in dependency order. PostgreSQL gets an empty data volume and a
   logical restore. Wait for readiness and HTTP ports, then watch for a stability
   window.
5. **Observe** container state, logs, memory, schema and row counts, SQL and HTTP
   checks and file manifests. Then confirm that Lifeboat's own idle probe is still
   running; if it is not, something outside the application disturbed the test and
   the run is `BLOCKED`.
6. **Compare** (a pure function), report, and clean up.

Both sides start from the same snapshot. The new version never starts from data
the current version has already changed.

Images are pinned by content ID. The current version of a service is the image its
production container runs, not what its tag points to now.

### States

`CREATED → PREFLIGHT → CAPTURING → SNAPSHOT_READY → BASELINE_STARTING →
BASELINE_VERIFYING → CANDIDATE_STARTING → UPGRADE_RUNNING → CANDIDATE_VERIFYING →
COMPARING → REPORTING → CLEANING → COMPLETED`

A live run may also become `FAILED`, `BLOCKED`, `CANCELLED` or `INTERRUPTED`. An
interrupted run can resume from `SNAPSHOT_READY`. Transitions are validated inside
the journal's database transaction.

## Design decisions

### Network isolation

A Docker `--internal` network blocks the internet but **not the host**. The bridge
has an address, and containers can reach any host service listening on it. On
Docker Engine 29.10.1, with an HTTP listener on the host:

| Network | Bridge gateway | Host listener from a container | Internet and DNS |
|---|---|---|---|
| `--internal` | has one | **reachable** | blocked |
| `--internal` with `gateway_mode_ipv4=isolated` and `gateway_mode_ipv6=isolated` | none | unreachable | blocked |

So every rehearsal network is internal, has IPv6 disabled and uses the isolated
gateway mode, which needs Docker Engine 28 or newer. Asking for isolation is not
trusted on its own. Before any application container exists, Lifeboat inspects the
network and, from a probe container, requires: no default route, failing IPv4 and
IPv6 connections, and no resolution of external or host names. A probe that cannot
run counts as a failure. There is no override.

Because the host has no route to these networks either, HTTP checks are sent by
`curl` from the probe container. The request is passed on standard input, so
tokens never appear in a process list.

### Copying without pausing production

Copying a live PostgreSQL data directory is not safe, and pausing production would
need guaranteed recovery. A command started with `docker exec` also outlives its
caller, so each connection is named after the run, recorded before it opens and
terminated if the exports do not finish. Lifeboat uses `pg_dump` over the local socket, which
needs no password or network path, copies files read-only, and never stops
anything. It classifies the result honestly: files copied while the application
runs are `best-effort`. If you require more, the run is blocked and tells you what
to stop.

### Recovery and ownership

- A resource is written to the journal **before** Docker is asked to create it.
- A running process holds an OS file lock, which the kernel releases if it dies, so
  there are no stale lock files.
- Deletion goes through one function that re-reads the labels and requires them to
  match this installation and run.
- A creation still in progress when a process is killed can finish during cleanup.
  Cleanup therefore repeats, a bounded number of times, until nothing is left.

Lifeboat does not claim exactly-once execution. Cleanup is safe to run again.

### Verdicts

- `FAIL` needs observed damage: a required check that regressed, or lost data.
- Observed damage outranks missing evidence.
- Otherwise, any blocking uncertainty is `INCONCLUSIVE`, as is having no required
  evidence at all.
- A current version that did not run properly is not a usable baseline, and a
  compared value that cannot be read on both sides is never a pass.
- Disturbance from outside the application is `BLOCKED`.
- Performance, schema changes and unprotected data changes are reported but never
  fail a run. There is no compatibility score.

### Adapters are data

Adapters are TOML manifests. They contribute no host code, cannot read host
variables and cannot send state-changing requests. They can contribute SQL
checks, which run inside the isolated copy of your database, so review a
third-party manifest as you would any query: what a check reads can appear in the
report. Vendor requirements they record are
advice shown before a run; the verdict comes only from what the rehearsal
observes.

## Extending

| To add | Implement | Touch |
|---|---|---|
| A container runtime | `ContainerRuntime`, with isolation that can be verified | a new crate, CLI wiring, the checks in `engine::isolation` |
| A database | role detection, capture, restore and a state collector | `discovery`, `engine::snapshot`, `engine::rehearsal`, `verify` |
| A snapshot backend | a capture strategy | `engine::snapshot` |
| A check type | a type in `core::checks` and a collector | `verify`, `config`, `adapters` |
| A report format | a function of `RunReport` | `report`, CLI |
| An application | a manifest | `adapters/` only; see [ADAPTERS.md](ADAPTERS.md) |
