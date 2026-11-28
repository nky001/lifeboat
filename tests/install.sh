#!/usr/bin/env bash
# Tests scripts/install.sh against a release built on the spot, with no network.
# Usage: tests/install.sh
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
FAILURES=0

ok() { printf '  ok    %s\n' "$1"; }
bad() {
  FAILURES=$((FAILURES + 1))
  printf '  FAIL  %s\n' "$1"
  sed 's/^/        /' "$WORK/out.txt" | tail -8
}

# A stand-in for the binary: the installer only has to deliver and run it.
release() { # version arch
  local name="lifeboat-$1-$2-unknown-linux-musl" dir="$WORK/releases/v$1"
  mkdir -p "$dir" "$WORK/build/$name"
  printf '#!/bin/sh\necho "lifeboat %s"\n' "$1" >"$WORK/build/$name/lifeboat"
  chmod 755 "$WORK/build/$name/lifeboat"
  tar -C "$WORK/build" -czf "$dir/$name.tar.gz" "$name"
  (cd "$dir" && sha256sum "$name.tar.gz" >"$name.tar.gz.sha256")
}

run() { # extra environment assignments...
  rm -rf "${WORK:?}/bin"
  env LIFEBOAT_BASE_URL="file://$WORK/releases" LIFEBOAT_INSTALL_DIR="$WORK/bin" \
    "$@" sh "$ROOT/scripts/install.sh" >"$WORK/out.txt" 2>&1
}

refused() { # description pattern environment...
  local description="$1" pattern="$2"
  shift 2
  if run "$@"; then
    bad "$description: it claimed success"
  elif [ -e "$WORK/bin/lifeboat" ]; then
    bad "$description: something was installed anyway"
  elif ! grep -qi -- "$pattern" "$WORK/out.txt"; then
    bad "$description: did not say why ($pattern)"
  else
    ok "$description"
  fi
}

arch="$(uname -m)"
release 9.9.9 "$arch"

if run LIFEBOAT_VERSION=9.9.9 && [ "$("$WORK/bin/lifeboat")" = "lifeboat 9.9.9" ]; then
  ok "installs the requested version"
else
  bad "installs the requested version"
fi

refused "a version that does not exist installs nothing" "download" LIFEBOAT_VERSION=1.2.3
refused "a malformed version is rejected" "version" LIFEBOAT_VERSION='9.9.9/../../x'

mkdir -p "$WORK/fake"
# The fake `uname` scripts expand their own $1, so single quotes are intended.
# shellcheck disable=SC2016
printf '#!/bin/sh\ncase "$1" in -s) echo Linux ;; -m) echo mips64 ;; esac\n' >"$WORK/fake/uname"
chmod 755 "$WORK/fake/uname"
refused "an unsupported processor is rejected" "mips64" LIFEBOAT_VERSION=9.9.9 "PATH=$WORK/fake:$PATH"
# shellcheck disable=SC2016
printf '#!/bin/sh\ncase "$1" in -s) echo Darwin ;; -m) echo arm64 ;; esac\n' >"$WORK/fake/uname"
refused "an unsupported system is rejected" "linux" LIFEBOAT_VERSION=9.9.9 "PATH=$WORK/fake:$PATH"

archive="$WORK/releases/v9.9.9/lifeboat-9.9.9-$arch-unknown-linux-musl.tar.gz"
printf 'tampered' >>"$archive"
refused "an altered download installs nothing" "checksum" LIFEBOAT_VERSION=9.9.9

# Piped into a shell, a half-downloaded script must not half-run.
release 9.9.9 "$arch"
rm -rf "${WORK:?}/bin"
head -c "$(($(wc -c <"$ROOT/scripts/install.sh") - 200))" "$ROOT/scripts/install.sh" |
  env LIFEBOAT_BASE_URL="file://$WORK/releases" LIFEBOAT_INSTALL_DIR="$WORK/bin" \
    LIFEBOAT_VERSION=9.9.9 sh >"$WORK/out.txt" 2>&1
if [ -e "$WORK/bin/lifeboat" ]; then
  bad "a truncated script installs nothing"
else
  ok "a truncated script installs nothing"
fi

printf '\n=== installer: %d failed\n' "$FAILURES"
[ "$FAILURES" -eq 0 ]
