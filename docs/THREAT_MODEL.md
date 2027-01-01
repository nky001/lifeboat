# Threat model

## What is protected

1. **Production state:** containers, volumes, databases, networks, files and
   configuration.
2. **The outside world:** no email, payment, webhook, push, cloud API, MQTT or
   device command caused by a rehearsal.
3. **Secrets and personal data** that pass through capture, execution and reports.
4. **The host.**

## Trust assumptions

| Component | Trust |
|---|---|
| The person running Lifeboat | Trusted. They can already control Docker |
| Docker Engine, kernel, `runc` | Trusted |
| Helper and probe images | Trusted. Resolved to a content ID per run, but **chosen by tag**; pin by digest for supply-chain assurance |
| Application images, current and candidate | **Untrusted** |
| Compose files, configuration, third-party adapters | Untrusted input; configuration can name data to copy, adapters cannot. Both can define SQL checks |
| Captured data | Sensitive; contents untrusted |

## The boundary is a container, not a VM

Rehearsal workloads share the host kernel. A kernel or runtime vulnerability, or
a misconfigured daemon, can break the boundary. **Do not rehearse images you
believe are malicious.** For stronger isolation, run Lifeboat inside a disposable
VM against a copy of the deployment, or set the engine's default runtime to a
sandboxed one such as gVisor.

## Required privileges

Access to the Docker socket, which is **root-equivalent** on the host. Lifeboat
adds no privilege beyond it, but a vulnerability in Lifeboat would carry it. The
socket is never mounted into any container Lifeboat creates.

## Threats and controls

| Threat | Control | Tested by |
|---|---|---|
| Workload reaches the internet | Internal network, no default route | active probe each run; unit and e2e tests |
| Workload reaches host services through the bridge | `isolated` gateway mode for IPv4 and IPv6; Engine 28+ required; IPAM must show no gateway | unit and end-to-end tests, probed every run |
| DNS used to exfiltrate | Probe requires external names not to resolve. Engine 28+ also includes the fix for CVE-2024-29018 | active probe |
| IPv6 bypass | IPv6 disabled on the network; no non-loopback default route; egress probe | active probe |
| Isolation silently not applied | Verified structurally and actively **before** any workload exists; a probe that cannot run counts as failure | `a_leaky_network_blocks_before_any_workload_starts` |
| Production network or endpoint reused | Only a new network is attached; `extra_hosts` dropped; `external` networks never joined | `workloads_cannot_receive_host_access` |
| Production port conflict or exposure | `ContainerSpec` cannot express a published port | by construction |
| Writable production mount | Production sources are mounted read-only, only into helpers with no network | `assert_production_untouched` |
| Host access from a workload | `privileged`, any added capability outside a short allowlist, devices, host namespaces, weakened seccomp/AppArmor, custom runtime or cgroup, `volumes_from` all block; `NET_RAW`, `MKNOD`, `AUDIT_WRITE` dropped; `no-new-privileges`; memory, CPU and PID limits | `every_host_escape_is_blocked` |
| Runtime or other Unix socket mounted | Blocked; cannot be overridden for runtime sockets | policy tests |
| Copying protected host paths | Component-wise deny list covering protected trees, their contents and their parents; `..` refused; binds overlapping the engine's data directory refused; local symlink targets re-checked | policy and planning tests |
| Network or host-backed "local" volume | Any driver option blocks, judged by what the engine reports for the volume, including `external` ones | planning tests |
| Creating a volume in production by reading it | Mounting a missing volume would create it, so every source must exist, checked at planning and again before copying | `audit_a_missing_production_volume_blocks_instead_of_being_created` |
| A database name that redirects `psql` elsewhere | Names that PostgreSQL tools would read as a connection string or an option block | planning test |
| Deleting something that is not ours | One delete path; requires managed, installation and run labels to match; names prove nothing | `a_resource_without_our_labels_is_never_deleted`, e2e `foreign` |
| Adopting an existing volume | Creation fails if the name exists | adapter code |
| Command injection | No shell interpolation of any input. Helper and probe scripts are constants; everything else is an argument vector | review |
| `psql` meta-command execution | Backslashes rejected in SQL checks | unit test |
| A SQL check that runs programs or leaves its read-only transaction | One `SELECT` or `WITH` statement only, in the isolated copy | unit test |
| curl option injection | Config passed on stdin with quoting; control characters rejected | unit tests |
| Secrets in files or process lists | Environment values have no `Serialize`; credential-like candidate variables are refused in the file; headers come from the environment and travel on stdin | unit tests |
| Secrets in reports or logs | Known values and URL credentials redacted from checks, findings, logs and timeline | `secrets_never_reach_the_report`, e2e |
| HTML or XML injection via logs or names | Escaping, control and bidi stripping, a CSP with no script source | report tests |
| Terminal escape sequences from a container | Control and bidi characters stripped from reports, errors and run history | report tests |
| Part of a secret surviving in truncated output | A partial line left by size truncation is dropped | unit test |
| Third-party adapter abuse | No host code; may not read host variables or send state-changing requests; cannot replace a built-in ID | adapter test |
| Damaging an unrelated directory | `--state-dir` is only taken over when new, empty or already Lifeboat's | journal test |
| A moved tag changing Lifeboat's own images | Helper and probe defaults pinned by digest | unit test |
| Disk exhaustion | Sizes measured and checked against free space before copying; log rotation | unit test |
| Memory exhaustion | Per-container limits; bounded exec capture, logs, channels and manifest entries | unit tests |
| Concurrent runs on one deployment | Lock per project | `a_second_run_against_the_same_deployment_is_refused` |
| Outside interference read as an application failure | The idle probe must still be running after evidence is collected, else the run is BLOCKED | unit test, e2e `disrupt-candidate`, `daemon-restart` |
| A credential under an innocent name leaking | Every value from `environment_from_host` is redacted whatever its name | `values_supplied_from_the_host_are_always_redacted` |
| An abandoned export carrying on in production | Connections are named after the run and recorded before they open; cancel, failure and `cleanup` terminate them and confirm they are gone | unit tests, e2e `release-cancel`, `release-kill` |
| An export stalling production behind a lock | `pg_dump` gives up after `lock_wait_timeout_secs` | e2e `lock-timeout` |
| Silent version drift | Content IDs; resume fingerprint | unit test |

## Residual risks and limitations

- **Production load.** `pg_dump` and file copies consume production I/O and CPU.
  `pg_dump` holds `ACCESS SHARE` locks, which block schema changes while it runs.
- **Abandoned sessions.** If Lifeboat is killed, or interrupted twice, an export
  keeps running until `lifeboat cleanup` or until it finishes. If the state
  directory is lost, find it by its `lifeboat/` application name.
- **Production exec.** Capture runs `psql`, `pg_dumpall` and `pg_dump` **inside**
  the production database container. They only read data, and the one other thing
  they do is terminate Lifeboat's own sessions. They are still processes in
  production.
- **Same engine.** Rehearsals compete with production for the host's resources.
  Limits cap each container, not the total. Prefer a quiet period.
- **Sensitive copies.** Snapshot volumes hold production data on the engine host;
  database dumps and role definitions, including password hashes, are written to
  the state directory (mode 0700/0600). Both are deleted at cleanup. With
  `keep_on_failure`, or after a crash, they remain until `lifeboat cleanup`.
  Deletion is not secure erasure.
- **Same credentials.** Rehearsal containers receive production environment
  values. They cannot send them anywhere, but a candidate image does see them.
- **SQL checks can read the copy.** They run as the database superuser inside the
  rehearsal. Their results appear in reports, so review third-party adapters.
- **Logs in reports.** Redaction covers known secrets. It cannot recognize
  personal data, or a secret that was never configured. Set
  `reporting.log_lines = 0` to store no logs.
- **Symlinked bind sources** are re-checked only when Lifeboat runs on the engine
  host. With a remote `DOCKER_HOST` the check cannot see the host filesystem.
- **Run directory names and Compose labels** are visible to anyone with Docker
  access.
- **Undetected writers.** Processes outside the Compose project may write during
  capture.
- **The upgrade script changes production.** Lifeboat only writes it, and only
  for a passing rehearsal. Running it stops the stack and creates new storage. It
  holds no environment values and deletes nothing, and it leaves exports of every
  database, including role password hashes, in an owner-only `backup-*`
  directory next to it. Remove that directory when you no longer need it. Anyone
  who can edit the script before you run it controls what it does.
- **No telemetry,** no account, and no network calls except to the Docker Engine
  (which pulls images from registries).
