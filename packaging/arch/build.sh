#!/usr/bin/env bash
# Makes the Arch package from the prebuilt tarball (packaging/linux/build-tarball.sh), without
# compiling anything:
#
#   dist/arch/PKGBUILD                               ready for `makepkg -si`
#   dist/sextant-bin-<version>-1-x86_64.pkg.tar.zst  ready for `sudo pacman -U`
#
#   packaging/arch/build.sh             uses the tarball in dist/ as a local source
#   SEXTANT_RELEASE_URL=https://…/releases/download/v0.1.0 packaging/arch/build.sh
#                                       writes a PKGBUILD that downloads the tarball from there
#                                       (the one to publish; the package is still built from the
#                                       local tarball, whose checksum goes into it)
#   SEXTANT_PKGBUILD_ONLY=1 …           only write the PKGBUILD
#
# makepkg is used when it is installed (an Arch system); otherwise an Arch container through
# docker or podman.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
tarball="sextant-$version-x86_64-linux.tar.gz"
[ -f "dist/$tarball" ] || { echo "dist/$tarball is missing: run packaging/linux/build-tarball.sh first" >&2; exit 1; }
sum=$(sha256sum "dist/$tarball" | cut -d' ' -f1)
url=${SEXTANT_HOMEPAGE:-https://github.com/${GITHUB_REPOSITORY:-OWNER/sextant}}
if [ -n "${SEXTANT_RELEASE_URL:-}" ]; then source="$SEXTANT_RELEASE_URL/$tarball"; else source="$tarball"; fi

out=dist/arch
rm -rf "$out"; mkdir -p "$out"
sed -e "s|@VERSION@|$version|" -e "s|@URL@|$url|" -e "s|@SOURCE@|$source|" -e "s|@SHA256@|$sum|" \
    packaging/arch/PKGBUILD.in > "$out/PKGBUILD"
# Beside the PKGBUILD makepkg takes the file as already downloaded, whichever source is named.
cp "dist/$tarball" "$out/"
echo "$out/PKGBUILD"
[ -z "${SEXTANT_PKGBUILD_ONLY:-}" ] || exit 0

if command -v makepkg >/dev/null && [ "$(id -u)" != 0 ]; then
    (cd "$out" && makepkg --force --nodeps)
else
    engine=$(command -v docker || command -v podman) || { echo "neither makepkg nor docker/podman is available" >&2; exit 1; }
    # makepkg refuses to run as root, so the container builds as an ordinary user and hands the
    # files back to whoever started it.
    "$engine" run --rm -v "$root/$out:/build" archlinux:base-devel bash -c "
        set -e
        useradd -m builder && chown -R builder /build
        su builder -c 'cd /build && makepkg --force --nodeps'
        chown -R $(id -u):$(id -g) /build"
fi
mv "$out"/sextant-bin-*.pkg.tar.zst dist/
rm -rf "$out/src" "$out/pkg"
ls dist/sextant-bin-*.pkg.tar.zst
