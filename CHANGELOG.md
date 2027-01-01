# Changelog

Versions follow [SemVer](https://semver.org/). Before 1.0, a minor version may
break compatibility. The configuration `version` and the report `schema_version`
are versioned separately.

## 0.3.0

- **`lifeboat upgrade <service> --to <image>`**: rehearses a PostgreSQL upgrade
  by export and restore, including the data path change in PostgreSQL 18, and
  compares owners, roles, extensions, row counts and sequences. A passing run
  writes `upgrade.sh`, which performs the same steps on your stack with the
  database off the network, keeps the old data and brings the old stack back if a
  step fails. See `docs/UPGRADE.md`.
- Report schema 1.2 adds an `upgrade` section; the summary format adds
  `database_upgrade`.
- The finding for an unrehearsed in-place major upgrade now points at `upgrade`.

## 0.2.2

More ways to install. The program itself is unchanged from 0.2.1.

- `.deb` and `.rpm` packages for x86-64 and ARM64, with shell completions.
- A container image, `ghcr.io/nky001/lifeboat`, with the Docker CLI and Compose.
- A Homebrew formula is attached to each release.
- `cargo binstall lifeboat` downloads the release binary.
- Python wheels and an npm package are built with every release, ready to
  publish as `lifeboat-cli`.
- `server.json` describes Lifeboat for the MCP Registry.

## 0.2.1

Dependency security update. Upgrade from 0.2.0.

- `serde_json` is updated past three advisories, one of which could overflow the
  stack when parsing untrusted JSON, and yanked releases of `serde` and
  `pin-project-lite` are replaced.

## 0.2.0

- **Rollback rehearsal** (`--rollback`, `rehearsal.rollback`): after the
  candidate is observed, its upgraded data is exported and the *old* images are
  started on it, so you learn whether going back is safe before you upgrade.
  See `docs/ROLLBACK.md`. Report schema 1.1 adds a `rollback` section.
- **`lifeboat mcp`**: a Model Context Protocol server so AI agents can plan,
  rehearse and read results with safe, validated tools. See `docs/MCP.md`.
- **`report --format summary`**: a compact digest for agents and scripts.

## 0.1.1

Security fixes. Upgrade from 0.1.0.

- A `--state-dir` that belongs to another user, directly or through a link, is
  refused untouched. Its owner could otherwise have replaced Lifeboat's records,
  and read HTML and JUnit reports, which were readable by everyone. All files in
  the state directory are now created readable by their owner only.
- An export left in a paused database container is no longer treated as ended.
- Release builds use GitHub Actions pinned to exact commits.

Also:

- An installer script that verifies the download before installing it.
- Clear reasons when Docker cannot be reached, such as missing permission.
- Published on crates.io: the command is the `lifeboat` crate, and
  `lifeboat-engine` has a library example.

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
