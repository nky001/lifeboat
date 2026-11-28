# Installing and removing Lifeboat

Requirements: Linux x86-64 or ARM64, Docker Engine 28.0 or newer with the Compose
plugin, and permission to use the Docker socket.

## From source

With Rust stable and a C compiler:

```sh
cargo install --path crates/lifeboat-cli --locked
lifeboat doctor
```

## From a release archive

No release has been published yet. Archives are built with
`scripts/package.sh <target>` and, once published, by the release workflow.

Download the archive and its `.sha256` file, check it, look at what is inside, and
copy one binary. Nothing here runs a script from the network.

```sh
sha256sum --check lifeboat-<version>-<target>.tar.gz.sha256
tar -tzf lifeboat-<version>-<target>.tar.gz
tar -xzf lifeboat-<version>-<target>.tar.gz
sudo install -m 0755 lifeboat-<version>-<target>/lifeboat /usr/local/bin/lifeboat
lifeboat doctor
```

A checksum from the same place as the archive only detects corruption. Releases
built by the workflow also carry a build provenance attestation:

```sh
gh attestation verify lifeboat-<version>-<target>.tar.gz --repo nky001/lifeboat
```

The binaries are dynamically linked against glibc.

## Shell completion

```sh
lifeboat completions bash | sudo tee /etc/bash_completion.d/lifeboat >/dev/null
# zsh and fish are also supported.
```

## Removing

Clean up **first**: the state directory is what proves which Docker resources are
Lifeboat's.

```sh
lifeboat cleanup --all
rm -r "${XDG_STATE_HOME:-$HOME/.local/state}/lifeboat"
sudo rm /usr/local/bin/lifeboat          # or: cargo uninstall lifeboat-cli
```

Lifeboat installs no service, daemon or configuration outside its state directory
and any `lifeboat.toml` you created. Its helper and probe images are ordinary
Docker images; remove them with `docker image rm` if nothing else uses them.
