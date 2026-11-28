# Using Lifeboat as a Rust library

Most people want the `lifeboat` command. The crates behind it are for building
the same checks into your own tool.

**The library interface is not stable.** Versions are 0.x: any minor release may
change it, and there is no compatibility promise. Pin an exact version. The
command line, its exit codes, `lifeboat.toml` and the JSON report are the
interfaces Lifeboat keeps compatible.

## The crates

All are on [crates.io](https://crates.io/crates/lifeboat-engine). To depend on
the engine:

```sh
cargo add lifeboat-engine@=0.1.1
```

| Crate | What you would use it for |
|---|---|
| `lifeboat-engine` | Planning and running a rehearsal |
| `lifeboat-core` | The model, safety policy, verdicts and the `ContainerRuntime` trait |
| `lifeboat-docker` | The Docker implementation of that trait |
| `lifeboat-discovery` | Reading a Compose deployment |
| `lifeboat-config` | Loading `lifeboat.toml` |
| `lifeboat-adapters` | Application adapters |
| `lifeboat-journal` | Durable run state and locks |
| `lifeboat-verify` | Collecting and comparing evidence |
| `lifeboat-report` | Rendering reports |

The engine depends on the `ContainerRuntime` trait, not on Docker, so its tests
run against an in-memory runtime. See [Architecture](ARCHITECTURE.md).

## Example: can this deployment be rehearsed?

[`crates/lifeboat-engine/examples/plan.rs`](../crates/lifeboat-engine/examples/plan.rs)
reads a Compose file, finds what is running and asks the engine whether a
rehearsal would be safe. It creates nothing. CI compiles it, so it matches the
current code.

```sh
cargo run -p lifeboat-engine --example plan -- compose.yaml app=example/app:2.0
```

## What you take on

If you call the engine yourself, you are also responsible for what the command
does for you:

- ask before reading production, which `pg_dump` loads;
- give the journal a private directory and keep it until every run is cleaned up;
- forward cancellation, and run cleanup after a crash, so that no export is left
  running in your database ([why](PRODUCTION.md#cancelling-and-recovering)).
