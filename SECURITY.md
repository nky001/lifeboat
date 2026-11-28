# Security policy

## Reporting

Please report privately, using GitHub's **Report a vulnerability** button under
the repository's Security tab. Do not open a public issue.

Report in particular:

- any way for a rehearsal workload to reach the host or a network;
- any way Lifeboat writes to, stops or deletes something it did not create;
- a secret appearing in a report, log, file with loose permissions or process list;
- injection through Compose files, configuration, adapters, logs or responses.

Include the version, Docker Engine version, and the smallest Compose project that
reproduces it. Never include real production data.

## Scope

Read [docs/THREAT_MODEL.md](docs/THREAT_MODEL.md). Container escapes through
kernel or runtime vulnerabilities, and the root-equivalence of the Docker socket,
are documented limitations rather than Lifeboat vulnerabilities.

## Supported versions

Pre-1.0: only the latest release receives fixes. No independent security audit
has been performed.
