# Changelog

Versions follow [SemVer](https://semver.org/). Before 1.0, a minor version may
break compatibility. The configuration `version` and the report `schema_version`
are versioned separately.

## 0.1.0

First release.

- Discovery of Docker Compose deployments, including the running project's name,
  with a safety assessment and a read-only `plan`.
- Capture through `pg_dump` and read-only file copies, with integrity checks and
  a stated consistency level.
- Test networks isolated from the internet and the host, verified before use.
- Current and new versions rehearsed from the same snapshot, in sequence or in
  parallel.
- Container, database, SQL, HTTP and file checks with five verdicts.
- Resume, cancel and cleanup after interruption.
- Terminal, JSON, HTML and JUnit reports.
- Experimental adapters for Paperless-ngx and Immich.
- Fail-closed safety checks: an allowlist of added capabilities, protected host
  paths and engine data refused, production volumes verified before they are
  read, and Lifeboat's own images pinned by digest.
- Cancelled, failed and killed runs end their own database sessions, which
  otherwise keep running in production. Exports give up on a locked table after
  `snapshot.lock_wait_timeout_secs`.
- Statically linked binaries that run on any Linux distribution, a five-minute
  demo and a guide to running in production.
