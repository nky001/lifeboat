#!/usr/bin/env bash
# Builds a release archive for one Linux target:
#   scripts/package.sh [target-triple]
# The binaries are statically linked, so one archive runs on any distribution.
# Needs `musl-gcc` (Debian and Ubuntu: musl-tools).
# Produces dist/lifeboat-<version>-<target>.tar.gz and its SHA-256 file. The
# archive includes a dependency and license inventory taken from Cargo.lock.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
target="${1:-$(uname -m)-unknown-linux-musl}"
case "$target" in
  x86_64-unknown-linux-musl | aarch64-unknown-linux-musl) ;;
  *)
    echo "unsupported target: $target" >&2
    exit 64
    ;;
esac

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
name="lifeboat-${version}-${target}"
out="${CARGO_TARGET_DIR:-target}"

cargo build --release --locked --target "$target" -p lifeboat-cli

rm -rf "dist/$name"
mkdir -p "dist/$name"
cp "$out/$target/release/lifeboat" README.md LICENSE CHANGELOG.md SECURITY.md "dist/$name/"
cargo metadata --format-version 1 --locked --filter-platform "$target" | python3 -I -c '
import json, sys
packages = sorted(json.load(sys.stdin)["packages"], key=lambda p: (p["name"], p["version"]))
print("crate\tversion\tlicense")
for package in packages:
    if package["source"] is not None:
        print(package["name"], package["version"], package["license"] or "see crate", sep="\t")
' >"dist/$name/DEPENDENCIES.tsv"

# Fixed order, owner and timestamps, so that identical inputs give an identical
# archive.
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime='UTC 2026-01-01' \
  -C dist -cf - "$name" | gzip -n >"dist/$name.tar.gz"
(cd dist && sha256sum "$name.tar.gz" >"$name.tar.gz.sha256")
echo "dist/$name.tar.gz"
