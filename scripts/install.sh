#!/bin/sh
# Installs a Lifeboat release.
#
#   curl -fsSL https://raw.githubusercontent.com/nky001/lifeboat/main/scripts/install.sh | sh
#
# Reading it first is a good idea. It downloads one release archive over HTTPS,
# checks its SHA-256, and copies one file. It never uses sudo.
#
# Settings (environment variables):
#   LIFEBOAT_VERSION      release to install, e.g. 0.2.2  [default: latest]
#   LIFEBOAT_INSTALL_DIR  where to put the binary
#                         [default: /usr/local/bin as root, else ~/.local/bin]
#   LIFEBOAT_BASE_URL     where releases are, for mirrors and testing
#
# The checksum detects a damaged or partly replaced download. It cannot show who
# built it; for that, with the GitHub CLI:
#   gh attestation verify <archive> --repo nky001/lifeboat

set -eu

REPOSITORY="https://github.com/nky001/lifeboat"

say() { printf '%s\n' "$*"; }
die() {
  printf 'error: %s\n' "$*" >&2
  exit 1
}

# Nothing runs until the whole script has arrived: it is only called on the last
# line.
main() {
  for tool in curl tar sha256sum uname mktemp install; do
    command -v "$tool" >/dev/null 2>&1 || die "this installer needs \`$tool\`"
  done

  [ "$(uname -s)" = Linux ] || die "Lifeboat runs on Linux only (this is $(uname -s))"
  case "$(uname -m)" in
    x86_64 | amd64) arch=x86_64 ;;
    aarch64 | arm64) arch=aarch64 ;;
    *) die "there is no release for $(uname -m); build from source instead" ;;
  esac

  # Only HTTPS from the official location. A different location is an explicit
  # choice by whoever runs this.
  protocols='=https'
  base="$REPOSITORY/releases/download"
  if [ -n "${LIFEBOAT_BASE_URL:-}" ]; then
    base="$LIFEBOAT_BASE_URL"
    protocols='=https,file'
    say "using releases from $base"
  fi

  version="${LIFEBOAT_VERSION:-}"
  if [ -z "$version" ]; then
    latest=$(curl -fsSL --proto '=https' -o /dev/null -w '%{url_effective}' \
      "$REPOSITORY/releases/latest") || die "cannot find the latest release"
    version=${latest##*/v}
  fi
  version=${version#v}
  case "$version" in
    '' | *[!0-9A-Za-z.-]* | *..*) die "\"$version\" is not a version number" ;;
    [0-9]*) ;;
    *) die "\"$version\" is not a version number" ;;
  esac

  if [ -n "${LIFEBOAT_INSTALL_DIR:-}" ]; then
    directory="$LIFEBOAT_INSTALL_DIR"
  elif [ "$(id -u)" = 0 ]; then
    directory=/usr/local/bin
  else
    directory="${HOME:?HOME is not set}/.local/bin"
  fi

  name="lifeboat-$version-$arch-unknown-linux-musl"
  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  trap 'exit 130' INT TERM HUP

  say "downloading Lifeboat $version for $arch"
  for file in "$name.tar.gz" "$name.tar.gz.sha256"; do
    curl -fsSL --proto "$protocols" -o "$work/$file" "$base/v$version/$file" ||
      die "download failed: $base/v$version/$file"
  done

  # Compare the digest itself, so that the checksum file cannot name another file.
  expected=$(cut -d ' ' -f 1 <"$work/$name.tar.gz.sha256")
  actual=$(sha256sum "$work/$name.tar.gz" | cut -d ' ' -f 1)
  if [ -z "$expected" ] || [ "$expected" != "$actual" ]; then
    die "checksum mismatch: the download is damaged or has been altered"
  fi
  say "checksum verified"

  tar -xzf "$work/$name.tar.gz" -C "$work" "$name/lifeboat" ||
    die "the archive does not contain the program"
  mkdir -p "$directory" || die "cannot create $directory"
  install -m 0755 "$work/$name/lifeboat" "$directory/lifeboat" ||
    die "cannot write to $directory; set LIFEBOAT_INSTALL_DIR, or run as a user who can"

  say "installed $("$directory/lifeboat" --version) to $directory/lifeboat"
  case ":${PATH:-}:" in
    *":$directory:"*) say "next: lifeboat doctor" ;;
    *) say "add $directory to your PATH, then run: lifeboat doctor" ;;
  esac
}

main "$@"
