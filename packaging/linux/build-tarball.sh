#!/usr/bin/env bash
# Builds the release binary once and stages it as a tarball every Linux package is made from:
#
#   dist/sextant-<version>-x86_64-linux.tar.gz
#     usr/bin/sextant
#     usr/share/applications/dev.sextant.Sextant.desktop
#     usr/share/icons/hicolor/scalable/apps/dev.sextant.Sextant.svg
#     usr/share/licenses/sextant/{LICENSE,NOTICE.md}
#     usr/share/doc/sextant/{README.md,70-sextant-uinput.rules}
#
# The tarball is also the "any distribution" download: unpack it into ~/.local
# (`tar -xzf sextant-*.tar.gz --strip-components=2 -C ~/.local`).
#
#   packaging/linux/build-tarball.sh            build, then stage
#   SEXTANT_BIN=path/to/sextant packaging/...   stage a binary that is already built
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
[ -n "$version" ] || { echo "cannot read the version from Cargo.toml" >&2; exit 1; }
arch=$(uname -m)
bin=${SEXTANT_BIN:-}
if [ -z "$bin" ]; then
    cargo build --release --locked -p sextant
    bin=target/release/sextant
fi
[ -x "$bin" ] || { echo "$bin is not an executable" >&2; exit 1; }

name="sextant-$version-$arch-linux"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
t="$stage/$name"
install -Dm755 "$bin" "$t/usr/bin/sextant"
install -Dm644 packaging/linux/dev.sextant.Sextant.desktop "$t/usr/share/applications/dev.sextant.Sextant.desktop"
install -Dm644 packaging/linux/dev.sextant.Sextant.svg "$t/usr/share/icons/hicolor/scalable/apps/dev.sextant.Sextant.svg"
install -Dm644 LICENSE "$t/usr/share/licenses/sextant/LICENSE"
install -Dm644 NOTICE.md "$t/usr/share/licenses/sextant/NOTICE.md"
install -Dm644 README.md "$t/usr/share/doc/sextant/README.md"
install -Dm644 packaging/linux/70-sextant-uinput.rules "$t/usr/share/doc/sextant/70-sextant-uinput.rules"

mkdir -p dist
# Reproducible: fixed order, owner and times, so the same binary gives the same checksum.
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime='2020-01-01 00:00Z' \
    -C "$stage" -cf - "$name" | gzip -n -9 > "dist/$name.tar.gz"
(cd dist && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
echo "dist/$name.tar.gz"
