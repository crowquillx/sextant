#!/usr/bin/env bash
# Makes dist/sextant-<version>-1.x86_64.rpm (Fedora, openSUSE, RHEL-likes) from the prebuilt
# tarball. Uses rpmbuild when installed, otherwise a Fedora container through docker or podman.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
tarball="sextant-$version-x86_64-linux.tar.gz"
[ -f "dist/$tarball" ] || { echo "dist/$tarball is missing: run packaging/linux/build-tarball.sh first" >&2; exit 1; }
homepage=${SEXTANT_HOMEPAGE:-https://github.com/${GITHUB_REPOSITORY:-OWNER/sextant}}
top=$(mktemp -d)
trap 'rm -rf "$top"' EXIT
mkdir -p "$top/SOURCES" "$top/SPECS"
cp "dist/$tarball" "$top/SOURCES/"
cp packaging/rpm/sextant.spec "$top/SPECS/"
args=(--define "_topdir /top" --define "version $version" --define "tarball $tarball" --define "homepage $homepage" -bb /top/SPECS/sextant.spec)
if command -v rpmbuild >/dev/null; then
    rpmbuild "${args[@]//\/top/$top}"
else
    engine=$(command -v docker || command -v podman) || { echo "neither rpmbuild nor docker/podman is available" >&2; exit 1; }
    "$engine" run --rm -v "$top:/top" fedora:latest bash -c "
        set -e
        dnf -y -q install rpm-build >/dev/null
        rpmbuild $(printf '%q ' "${args[@]}")
        chown -R $(id -u):$(id -g) /top"
fi
cp "$top"/RPMS/x86_64/sextant-*.rpm dist/
ls dist/sextant-*.rpm
