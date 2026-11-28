# Troubleshooting

Start with `lifeboat doctor`, then `lifeboat plan`, which lists every blocker with
a next step. `-v` or `LIFEBOAT_LOG=debug` adds diagnostics.

| Symptom | Cause | Fix |
|---|---|---|
| `database-not-running` with `no-production-container` | The stack is down, or was started from different Compose files so it could not be detected | `docker compose ls`, then `--project` or `deployment.project` |
| `several running projects were started from these files` | Staging and production share a Compose file | Choose with `--project` |
| `engine-too-old` | Below Docker 28.0 | Upgrade the engine |
| `isolation could not be verified` | The engine did not build an isolated network, or the probe image lacks tools | Do not work around it. Check the engine version and `images.probe` |
| `forbidden-bind-mount` | Copying that host path is unsafe | `rehearsal.skip_mounts`, if the upgrade does not need it |
| `privileged-service`, `device-passthrough`, `host-network` | Cannot be isolated | `rehearsal.exclude_services` |
| `consistency-requirement` | Writers are running | Stop application services (leave PostgreSQL up), or relax `snapshot.require` |
| `not enough disk space` | The copies would not fit | Free space, or skip large mounts the upgrade does not touch |
| App never becomes ready in either version | It needs an external service at startup, more memory, or more time | Check the logs in the report; raise limits or the timeout |
| `INCONCLUSIVE`, "fails on the current version too" | The check or app is already unhealthy | Fix the baseline, or make that check optional |
| `... on the production database failed` | The local socket requires a password, or an unusual image | Not supported yet |
| PostgreSQL service not recognized | Custom image name | `[services.<name>] role = "postgres"` |
| `BLOCKED`: `gave up waiting for a table lock` | A migration or long transaction holds a table lock | Run again when it has finished, or raise `snapshot.lock_wait_timeout_secs` |
| `database session lifeboat/... may still be running` | Lifeboat could not end its own export | Fix the reported error and run `lifeboat cleanup <run>` again, or end it with `pg_terminate_backend` |
| A run shows `INTERRUPTED` | The process died | `lifeboat runs resume <run>` or `lifeboat cleanup <run>` |
| Cleanup reports "ownership not proven" | A resource has a journaled name but not the labels | Inspect it yourself; Lifeboat will not delete it |

## Removing everything

```sh
lifeboat cleanup --all
docker ps -a --filter label=io.lifeboat.managed=true      # should be empty
docker network ls --filter label=io.lifeboat.managed=true
docker volume ls --filter label=io.lifeboat.managed=true
rm -r "${XDG_STATE_HOME:-$HOME/.local/state}/lifeboat"
rm "$(command -v lifeboat)"
```

Run `cleanup` **before** deleting the state directory. Without it, Lifeboat cannot
prove which resources are its own. Lifeboat's helper and probe images are ordinary
Docker images; remove them with `docker image rm` if unwanted.
