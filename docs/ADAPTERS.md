# Adapters

An adapter is a TOML manifest. It identifies an application by image repository,
contributes checks and policies, and records requirements the vendor documents.
It cannot run code on your host, read your environment or send state-changing
requests.

A manifest can include SQL checks. Each must be a single `SELECT` or `WITH`
statement, and runs in the isolated copy of your database as its superuser.
Nothing there can reach production or the network, but a query can read any data
in that copy and its result is written to the report. Read a third-party manifest
before you load it.

## Built-in adapters

| Adapter | Status | Adds |
|---|---|---|
| `paperless-ngx` | experimental | Login page check, document count, protected documents table and original files, two documented v3 requirements |
| `immich` | experimental | Server ping, documented upgrade path, known fatal log messages, ignores Immich's start-up marker files. Add your own asset count and media protection |

Both have been exercised against real releases with small synthetic libraries.
They stay `experimental` until proven on large, real ones.

Any application works without an adapter, using the built-in container and
PostgreSQL checks plus the checks in `lifeboat.toml`.

## Documented requirements are advice

`upgrade_paths`, `required_env` and `postgres_minimum` produce **advisory**
findings from configuration alone. They never decide the verdict. The rehearsal
is the evidence. This keeps a stale rule from failing a good upgrade, and a
missing rule from passing a bad one.

## Writing one

Start from [`examples/adapter.example.toml`](../examples/adapter.example.toml)
and load it with:

```toml
[adapters]
manifests = ["my-app.toml"]
```

Then run `lifeboat adapters list` and `lifeboat plan`.

| Placeholder | Resolves to |
|---|---|
| `service = "@"` | The matched application service |
| `service = "@database"` | Its PostgreSQL dependency, or the only PostgreSQL service |
| `"@:/path"` in `files` | A path of the matched service |

When several services share an image (web, worker), the one publishing a port that
the adapter's HTTP checks use is chosen.

Without a PostgreSQL service (for example SQLite), SQL checks and protected
tables are dropped, and the coverage section says the database was not verified.

## Guidance

- Prefer checks that fail when **users** would notice: counts of accessible
  objects, not process health.
- Protect only data that must never shrink.
- Cite a primary source for every requirement.
- Do not add checks that need credentials; users add those in `lifeboat.toml`.

To contribute a built-in adapter, add `crates/lifeboat-adapters/adapters/<name>/adapter.toml`, register it
in `crates/lifeboat-adapters/src/registry.rs`, and add resolution tests.
