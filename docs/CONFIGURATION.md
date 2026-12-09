# Configuration reference

One file, `lifeboat.toml`. `lifeboat init` writes a commented copy;
`lifeboat config validate` checks it. **Unknown keys are errors.** Every problem
is reported at once. Relative paths are relative to the file's directory. Command
line flags win over the file.

```toml
version = 1                      # required
```

## `[deployment]`

| Key | Default | Meaning |
|---|---|---|
| `compose_files` | `compose.yaml` and the usual alternatives | Files in override order |
| `project` | detected, else Compose's default | Needed only when detection cannot decide. If no containers exist under the default name, Lifeboat selects the single running project started from the same Compose files; with several it stops and asks |

## `[candidate]`

| Key | Meaning |
|---|---|
| `images.<service>` | Image to rehearse. Also `--candidate service=image` |
| `environment.<service>.<NAME>` | Candidate-only variable. Names that look like credentials are rejected |
| `environment_from_host.<service>` | Variable names read from the environment of `lifeboat` |

## `[rehearsal]`

| Key | Default | Meaning |
|---|---|---|
| `exclude_services` | `[]` | Not rehearsed. Excluding something a rehearsed service depends on blocks |
| `skip_mounts` | `[]` | `"service:/path"`. Not copied. A skipped volume starts empty; a skipped bind mount is not mounted |
| `strategy` | `"sequential"` | or `"parallel"` |
| `startup_timeout_secs` | `600` | 10–86400. Restore time is not counted |
| `stability_window_secs` | `20` | Time services must stay up afterwards |
| `keep_on_failure` | `false` | Keep resources **and the production data snapshot** unless the verdict is PASS |
| `rollback` | `"off"` | `"check"` also rehearses going back and reports it; `"require"` makes an unsafe or unverified rollback fail the verdict. See [ROLLBACK.md](ROLLBACK.md) |

There is no setting that grants a rehearsal network access.

## `[resources]`

| Key | Default |
|---|---|
| `memory_mb_per_service` | `1024` |
| `cpus_per_service` | `2.0` |
| `pids_per_service` | `1024` |
| `min_free_disk_mb` | `2048` |

## `[snapshot]`

| Key | Default | Meaning |
|---|---|---|
| `require` | `"best-effort"` | The weakest acceptable classification, below |
| `lock_wait_timeout_secs` | `60` | How long `pg_dump` waits for a table lock before the run is blocked (1–3600). A waiting export holds the locks it already has |

`require`:

| Value | Meaning |
|---|---|
| `best-effort` (default) | Accept any capture |
| `crash-consistent` | Not produced by any current backend, so it behaves like `database-consistent` |
| `database-consistent` | Writers may run only if one database and no files are captured |
| `application-consistent` | No application service running during capture. Stop them yourself and leave PostgreSQL up |

Lifeboat never stops or pauses production.

## `[images]`

| Key | Default | Needs |
|---|---|---|
| `helper` | `debian:bookworm-slim`, pinned by digest | `sh`, GNU `cp`, `du`, `df` |
| `probe` | `curlimages/curl:8.17.0`, pinned by digest | `sh`, `curl`, `nslookup`, `awk`, `sleep` |

The helper reads your data, so the defaults are pinned: a moved tag cannot change
what runs. The pins are updated with new Lifeboat releases. If you override
them, for example to use a private mirror, use `name@sha256:...` too.

## `[adapters]`

| Key | Default | Meaning |
|---|---|---|
| `auto_detect` | `true` | Match adapters by image repository |
| `enable` | `[]` | Adapter IDs to apply |
| `manifests` | `[]` | Extra manifest files |

## `[services.<name>]`

| Key | Meaning |
|---|---|
| `role` | `"postgres"`, `"unsupported-database"` or `"application"`. Set `"postgres"` for a custom PostgreSQL image |
| `fatal_log_patterns` | Substrings that fail the service when logged |

## `[[checks.http]]`

Sent from inside the rehearsal network to `http://<service>:<port><path>`.
Redirects are not followed.

| Key | Default | Meaning |
|---|---|---|
| `id`, `service`, `port`, `path` | required | |
| `method` | `"GET"` | `GET`, `HEAD`, `POST` |
| `allow_state_changing` | `false` | Required for `POST` (sent once) |
| `body` | | Request body |
| `headers` | | Non-sensitive. `Authorization` and `Cookie` are rejected here |
| `headers_from_env` | | `Header = "HOST_VARIABLE"` for credentials |
| `expect_status` | `[200]` | |
| `expect_json` | | `[{ pointer = "/status", equals = "ok" }]`; omit `equals` to require presence |
| `measure` | | `[{ name, pointer, rule }]`, scalars only |
| `samples` | `3` | 1–20 |
| `mandatory` | `true` | |

`rule`: `equal`, `not_decreased`, `not_increased`.

HTTPS and multi-step logins are not supported yet. For authenticated APIs, use a
token header. Rehearsal data is a copy of production, so production API tokens
work.

## `[[checks.sql]]`

Run with `psql` in the rehearsal database, inside a read-only transaction, in the
database named by `POSTGRES_DB`. The query must return one value.

| Key | Meaning |
|---|---|
| `id`, `service`, `query` | required; one `SELECT` or `WITH` statement, no other `;`, no backslashes |
| `equals` | Required result, as text |
| `compare` | `equal`, `not_decreased`, `not_increased` between versions |
| `mandatory` | default `true` |

At least one of `equals` and `compare`. A query that errors **fails** the check.

## `[database]`

`protected_tables = ["public.documents_document"]`: losing rows or the table is a
FAIL. A name that matches nothing makes the run INCONCLUSIVE. Other shrinking
tables are listed for review.

## `[files]`

| Key | Meaning |
|---|---|
| `protected` | `"service:/path"` prefixes. A missing or changed file is a FAIL; a prefix matching nothing is INCONCLUSIVE |
| `ignored` | Prefixes left out of comparison |

Candidate files are compared with **baseline** files after both ran, so changes
the current version also makes do not appear.

## `[performance]`

`startup_ratio` (2.0), `memory_ratio` (1.5), `latency_ratio` (2.0). These only
control what is reported. Performance never fails a run.

## `[reporting]`

`formats` (default `["json", "html", "junit"]`; JSON is always written) and
`log_lines` (default 200 per service, 0 stores none).

## Environment variables

| Variable | Meaning |
|---|---|
| `LIFEBOAT_CONFIG`, `LIFEBOAT_STATE_DIR` | Defaults for the flags |
| `LIFEBOAT_LOG` | Diagnostic log filter |
| `DOCKER_HOST` | Engine to use |
| `NO_COLOR` | Disable colour |

The state directory defaults to `$XDG_STATE_HOME/lifeboat`, else
`~/.local/state/lifeboat`. `--state-dir` must name a new directory, an empty one,
or one Lifeboat already uses. It is made private to your user, so Lifeboat refuses
any other directory without changing it.

## Exit codes (stable contract)

`0` PASS · `1` FAIL · `2` INCONCLUSIVE · `3` BLOCKED · `4` CANCELLED ·
`64` usage or configuration error · `70` internal or engine error ·
`130` second interrupt during cancellation.

## JSON report compatibility

`schema_version` is `MAJOR.MINOR`. Within a major version fields are only added.
Treat unknown fields as ignorable.
