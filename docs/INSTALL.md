# Installing and removing Lifeboat

Requirements: Linux x86-64 or ARM64, Docker Engine 28.0 or newer with the Compose
plugin, and permission to use the Docker socket.

## Quick install

```sh
curl -fsSL https://raw.githubusercontent.com/nky001/lifeboat/main/scripts/install.sh | sh
lifeboat doctor
```

The [script](../scripts/install.sh) is short: read it first if you like. It
downloads the latest release over HTTPS, checks its SHA-256 and copies one file to
`~/.local/bin`, or to `/usr/local/bin` when run as root. It never uses `sudo`.
`LIFEBOAT_VERSION` and `LIFEBOAT_INSTALL_DIR` change what and where.

## Debian, Ubuntu, Fedora and RHEL packages

Each release has `.deb` and `.rpm` packages with shell completions included:

```sh
version=0.2.2
arch=$(dpkg --print-architecture)     # amd64 or arm64
curl -fLO "https://github.com/nky001/lifeboat/releases/download/v$version/lifeboat_${version}_$arch.deb"
sudo apt install "./lifeboat_${version}_$arch.deb"
```

```sh
version=0.2.2
curl -fLO "https://github.com/nky001/lifeboat/releases/download/v$version/lifeboat-$version-1.$(uname -m).rpm"
sudo dnf install "./lifeboat-$version-1.$(uname -m).rpm"
```

## Container image

The image includes the Docker CLI and the Compose plugin. Lifeboat needs the
Docker socket, and your project directory at the same path as on the host:

```sh
docker run --rm -it \
  -v /var/run/docker.sock:/var/run/docker.sock \
  -v "$PWD:$PWD" -w "$PWD" \
  -v lifeboat-state:/var/lib/lifeboat \
  ghcr.io/nky001/lifeboat check --candidate app=example/app:2.0
```

Access to the Docker socket is equivalent to root on the host. Keep the
`lifeboat-state` volume: it records which Docker resources a run created, so that
`cleanup` can remove them.

## Download a release

Releases are single, statically linked binaries for x86-64 and ARM64, so the same
file runs on any Linux distribution.

```sh
version=0.2.2
name="lifeboat-$version-$(uname -m)-unknown-linux-musl"
base="https://github.com/nky001/lifeboat/releases/download/v$version"
curl -fL --remote-name-all "$base/$name.tar.gz" "$base/$name.tar.gz.sha256"
sha256sum -c "$name.tar.gz.sha256"
tar -xzf "$name.tar.gz"
sudo install -m 0755 "$name/lifeboat" /usr/local/bin/lifeboat
lifeboat doctor
```

Stop if `sha256sum` does not print `OK`. A checksum from the same place as the
archive only detects damage. To check that the archive was built by this
repository's release workflow, use the GitHub CLI:

```sh
gh attestation verify "$name.tar.gz" --repo nky001/lifeboat
```

These steps run no script from the network.

## Install with npm

The `lifeboat-cli` package on [npm](https://www.npmjs.com/package/lifeboat-cli)
holds the same static binaries and runs no install scripts:

```sh
npm install -g lifeboat-cli      # or run it once: npx -y lifeboat-cli doctor
lifeboat doctor
```

## Install with pip, pipx or uv

The `lifeboat-cli` package on [PyPI](https://pypi.org/project/lifeboat-cli/) holds
the same static binary, so nothing is compiled:

```sh
pipx install lifeboat-cli        # or: uv tool install lifeboat-cli
lifeboat doctor
```

It installs the `lifeboat` command. Upgrade with `pipx upgrade lifeboat-cli`.

## Install with Cargo

With Rust 1.92 or newer and a C compiler, build the published version from
[crates.io](https://crates.io/crates/lifeboat):

```sh
cargo install lifeboat --locked
lifeboat doctor
```

Cargo puts the program in `~/.cargo/bin`. Run the same command again to upgrade.

With [cargo-binstall](https://github.com/cargo-bins/cargo-binstall), the release
binary is downloaded instead of compiled:

```sh
cargo binstall lifeboat
```

## Build from source

From a checkout of the repository:

```sh
cargo install --path crates/lifeboat-cli --locked
lifeboat doctor
```

`scripts/package.sh` builds the same archive a release contains.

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
sudo rm /usr/local/bin/lifeboat          # or: cargo uninstall lifeboat
# or: sudo apt remove lifeboat, sudo dnf remove lifeboat, pipx uninstall lifeboat-cli, npm uninstall -g lifeboat-cli
```

Lifeboat installs no service, daemon or configuration outside its state directory
and any `lifeboat.toml` you created. Its helper and probe images are ordinary
Docker images; remove them with `docker image rm` if nothing else uses them.
