# Contributing

Read [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) and
[docs/THREAT_MODEL.md](docs/THREAT_MODEL.md) first.

## Build and test

You need stable Rust (`rustup` reads `rust-toolchain.toml`) and a C compiler for
the bundled SQLite. These tests need no Docker:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Changes to the engine, Docker adapter, discovery or isolation also need the
end-to-end suite. Run it only on a **disposable** Linux host with Docker 28+, the
Compose plugin, `python3` and `iproute2`. It creates and removes its own test
application, and one scenario restarts the Docker daemon.

```sh
cargo build
LIFEBOAT="$PWD/target/debug/lifeboat" tests/e2e/run.sh
LIFEBOAT="$PWD/target/debug/lifeboat" tests/e2e/run.sh hidden rows   # selected scenarios
```

The test application's upgrade failures are deliberately injected. After each
scenario the suite checks that the live test stack is unchanged and that nothing
created by Lifeboat is left behind.

After a deliberate change to report output, update the golden files with
`UPDATE_GOLDEN=1 cargo test -p lifeboat-report` and review the diff.

## Rules

1. Nothing may write to, stop or reconfigure a production resource.
2. Resources are created and deleted only through `engine::provision`.
3. Application containers must never gain published ports, host mounts or other
   host access.
4. Network isolation has no off switch.
5. Missing evidence is "unavailable", never a pass.
6. No `unsafe`. No `unwrap`, `expect` or `panic` outside tests.
7. No shell interpolation of input.
8. A bug fix comes with a test that fails without it.
9. Documentation describes only what has been run.

## Releasing

Update the version in `Cargo.toml` and the changelog, then push a `vX.Y.Z` tag.
The release workflow tests the packaged binaries and creates a **draft** release.
Download one, check it as [INSTALL.md](docs/INSTALL.md) describes, then publish.

## Adapters

See [docs/ADAPTERS.md](docs/ADAPTERS.md). New adapters start as `experimental`.

## Pull requests

Keep them small and focused, and explain why the change is needed. Contributions
are accepted under the repository license.
