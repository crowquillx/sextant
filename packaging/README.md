# Packaging

One build per platform; every package is made from that binary, so nothing is compiled twice
and nobody who installs a package compiles anything.

| Download | For | Made by |
|---|---|---|
| `sextant-<v>-x86_64-linux.tar.gz` | any Linux distribution | `packaging/linux/build-tarball.sh` |
| `sextant-bin-<v>-1-x86_64.pkg.tar.zst`, `PKGBUILD` | Arch, CachyOS, EndeavourOS, Manjaro | `packaging/arch/build.sh` |
| `sextant_<v>_amd64.deb` | Debian, Ubuntu, Mint, Pop!_OS | `packaging/deb/build.sh` |
| `sextant-<v>-1.x86_64.rpm` | Fedora, openSUSE, RHEL-likes | `packaging/rpm/build.sh` |
| `sextant-<v>-x86_64-windows.zip` | Windows, portable | `packaging/windows/package.ps1` |
| `sextant-<v>-x86_64-windows-setup.exe` | Windows, installer | `packaging/windows/package.ps1` |

Everything lands in `dist/`.

## Locally

```sh
packaging/linux/build-tarball.sh   # the only step that compiles (cargo build --release)
packaging/arch/build.sh            # Arch package from that tarball
packaging/deb/build.sh
packaging/rpm/build.sh
```

The Arch and RPM scripts use `makepkg` / `rpmbuild` when installed and otherwise a container
through docker or podman, so all of them run on any distribution.

Installing on Arch without building:

```sh
sudo pacman -U dist/sextant-bin-*.pkg.tar.zst
# or, from a published release: download its PKGBUILD into an empty folder, then
makepkg -si      # downloads the release tarball, checks its sha256, installs
```

Without a package manager:

```sh
tar -xzf sextant-*-x86_64-linux.tar.gz --strip-components=2 -C ~/.local   # ~/.local/bin/sextant
```

On Windows, in a "Developer PowerShell" with Rust installed:

```powershell
pwsh packaging\windows\package.ps1
```

## Releases

`.github/workflows/release.yml` does all of the above on GitHub's machines. Set the version in
`Cargo.toml` (`[workspace.package]`), commit, then:

```sh
git tag v0.1.0 && git push origin v0.1.0
```

The workflow refuses a tag that does not match `Cargo.toml`, runs the tests, builds, installs the
Arch package in a clean Arch container and runs it, and publishes a release with every file plus
`SHA256SUMS`. "Run workflow" on the Actions page builds the same files without publishing.

The Linux binary is built on Ubuntu 22.04 so that it also runs on distributions with an older
glibc than the newest. A binary built locally on a newer system needs that system's glibc or
newer; the `.deb` records the exact minimum.

## What the packages contain

`/usr/bin/sextant`, an application-menu entry, the icon, the licence and notices, the README,
and an *optional* udev rule in `/usr/share/doc/sextant/` (not installed into `/etc`: it widens
who may create virtual input devices, which should be your decision; `sextant doctor` says when
it is needed).

The menu entry and icon are the ones `sextant install` writes; a test keeps the two in step.

## Not verified

- The Windows script, the installer script and the release workflow have never run: there is no
  Windows machine and no GitHub repository here. Expect to fix small things on the first run.
- The Windows executable itself has never been run either; see `docs/WINDOWS.md`.
- Nothing is code-signed. Windows SmartScreen will warn about the installer and the executable
  until they are signed with a certificate.
- No AppImage, Flatpak or Snap. Sextant needs the host's Wayland compositor protocols, input
  devices, keyring and the game's log file, which those sandboxes restrict; the tarball is the
  portable option.
- x86_64 only.
