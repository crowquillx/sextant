#!/usr/bin/env bash
# Makes dist/sextant_<version>_amd64.deb (Debian, Ubuntu, Mint, Pop!_OS) from the prebuilt tarball.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
name="sextant-$version-x86_64-linux"
[ -f "dist/$name.tar.gz" ] || { echo "dist/$name.tar.gz is missing: run packaging/linux/build-tarball.sh first" >&2; exit 1; }
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
tar -xzf "dist/$name.tar.gz" -C "$stage"
pkg="$stage/$name"
# Debian keeps licences under /usr/share/doc/<package>/copyright.
install -Dm644 "$pkg/usr/share/licenses/sextant/LICENSE" "$pkg/usr/share/doc/sextant/copyright"
install -Dm644 "$pkg/usr/share/licenses/sextant/NOTICE.md" "$pkg/usr/share/doc/sextant/NOTICE.md"
rm -rf "$pkg/usr/share/licenses"
# The newest glibc symbol the binary asks for is the oldest glibc it runs on.
glibc=$(objdump -T "$pkg/usr/bin/sextant" | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -V | tail -1)
size=$(du -sk "$pkg/usr" | cut -f1)
mkdir -p "$pkg/DEBIAN"
cat > "$pkg/DEBIAN/control" <<CONTROL
Package: sextant
Version: $version
Architecture: amd64
Maintainer: Sextant packagers <noreply@invalid>
Section: games
Priority: optional
Installed-Size: $size
Depends: libc6 (>= $glibc), libgcc-s1, libxkbcommon0, libwayland-client0, libvulkan1
Recommends: xdg-desktop-portal, libasound2t64 | libasound2, gnome-keyring | kwalletmanager | keepassxc
Suggests: xwayland
Homepage: ${SEXTANT_HOMEPAGE:-https://github.com/${GITHUB_REPOSITORY:-OWNER/sextant}}
Description: Path of Exile 1 and 2 overlay
 Price checks, trade search and notifications, stash and sales tracking, builds
 and the passive tree, a levelling guide, session statistics, map warnings and
 reference sheets, drawn over the game on Wayland.
CONTROL
dpkg-deb --root-owner-group --build "$pkg" "dist/sextant_${version}_amd64.deb" >/dev/null
echo "dist/sextant_${version}_amd64.deb"
