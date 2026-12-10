#!/usr/bin/env bash
# Builds .deb and .rpm packages from a release archive made by scripts/package.sh:
#   packaging/linux-packages.sh <target-triple>
# Run it on the target's own architecture: the packaged binary writes its shell
# completions. Needs dpkg-deb and rpmbuild (Debian and Ubuntu: dpkg, rpm).
# Produces dist/lifeboat_<version>_<arch>.deb and dist/lifeboat-<version>-1.<arch>.rpm,
# each with a SHA-256 file.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
target="${1:?usage: packaging/linux-packages.sh <target-triple>}"
case "$target" in
  x86_64-unknown-linux-musl) deb_arch=amd64 rpm_arch=x86_64 ;;
  aarch64-unknown-linux-musl) deb_arch=arm64 rpm_arch=aarch64 ;;
  *)
    echo "unsupported target: $target" >&2
    exit 64
    ;;
esac

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
name="lifeboat-${version}-${target}"
archive="dist/$name.tar.gz"
test -f "$archive" || { echo "missing $archive: run scripts/package.sh $target first" >&2; exit 66; }
maintainer="nky001 <40685535+nky001@users.noreply.github.com>"
summary="Rehearse a Docker Compose upgrade on an isolated copy of your data"
homepage="https://lifeboat.niti.life"
# Fixed timestamps, so that identical inputs give identical packages.
export SOURCE_DATE_EPOCH=1767225600

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
tar -C "$work" -xzf "$archive"
unpacked="$work/$name"
binary="$unpacked/lifeboat"

# The file tree both packages install.
root="$work/root"
install -D -m 0755 "$binary" "$root/usr/bin/lifeboat"
for doc in README.md CHANGELOG.md SECURITY.md DEPENDENCIES.tsv; do
  install -D -m 0644 "$unpacked/$doc" "$root/usr/share/doc/lifeboat/$doc"
done
install -D -m 0644 "$unpacked/LICENSE" "$root/usr/share/licenses/lifeboat/LICENSE"
mkdir -p "$root/usr/share/bash-completion/completions" "$root/usr/share/zsh/vendor-completions" \
  "$root/usr/share/fish/vendor_completions.d"
"$binary" completions bash >"$root/usr/share/bash-completion/completions/lifeboat"
"$binary" completions zsh >"$root/usr/share/zsh/vendor-completions/_lifeboat"
"$binary" completions fish >"$root/usr/share/fish/vendor_completions.d/lifeboat.fish"
find "$root" -exec touch -h -d "@$SOURCE_DATE_EPOCH" {} +

# Debian package.
deb="$work/deb"
cp -a "$root" "$deb"
mkdir -p "$deb/DEBIAN"
installed_kb="$(du -sk "$root" | cut -f1)"
cat >"$deb/DEBIAN/control" <<EOF
Package: lifeboat
Version: $version
Architecture: $deb_arch
Maintainer: $maintainer
Installed-Size: $installed_kb
Suggests: docker-ce | docker.io
Section: admin
Priority: optional
Homepage: $homepage
Description: $summary
 Lifeboat copies a running Docker Compose application's data into isolated
 rehearsal environments, runs the current and the new version side by side,
 and reports what the upgrade broke and whether you could roll back.
 Production is only read. Needs Docker Engine 28 or newer.
EOF
deb_file="dist/lifeboat_${version}_${deb_arch}.deb"
dpkg-deb --root-owner-group -Zxz --build "$deb" "$deb_file" >/dev/null

# RPM package.
rpm_top="$work/rpm"
mkdir -p "$rpm_top"/{BUILD,RPMS,SOURCES,SPECS,SRPMS}
cat >"$rpm_top/SPECS/lifeboat.spec" <<EOF
Name:           lifeboat
Version:        $version
Release:        1
Summary:        $summary
License:        Apache-2.0
URL:            $homepage
Packager:       $maintainer
BuildArch:      $rpm_arch
Suggests:       docker

%global debug_package %{nil}
%global __os_install_post %{nil}
%global _build_id_links none

%description
Lifeboat copies a running Docker Compose application's data into isolated
rehearsal environments, runs the current and the new version side by side,
and reports what the upgrade broke and whether you could roll back.
Production is only read. Needs Docker Engine 28 or newer.

%install
cp -a "$root"/. %{buildroot}/

%files
%license /usr/share/licenses/lifeboat/LICENSE
/usr/bin/lifeboat
/usr/share/doc/lifeboat
/usr/share/bash-completion/completions/lifeboat
/usr/share/zsh/vendor-completions/_lifeboat
/usr/share/fish/vendor_completions.d/lifeboat.fish
EOF
rpmbuild --quiet -bb --define "_topdir $rpm_top" --define "_buildhost lifeboat" \
  --define "use_source_date_epoch_as_buildtime 1" --define "clamp_mtime_to_source_date_epoch 1" \
  --target "$rpm_arch" "$rpm_top/SPECS/lifeboat.spec"
rpm_file="dist/lifeboat-${version}-1.${rpm_arch}.rpm"
cp "$rpm_top/RPMS/$rpm_arch/lifeboat-${version}-1.${rpm_arch}.rpm" "$rpm_file"

(cd dist && for f in "$(basename "$deb_file")" "$(basename "$rpm_file")"; do sha256sum "$f" >"$f.sha256"; done)
echo "$deb_file"
echo "$rpm_file"
