# Sextant from the prebuilt release tarball: nothing is compiled.
# Built by packaging/rpm/build.sh, which passes `version` and `tarball`.
Name:           sextant
Version:        %{version}
Release:        1
Summary:        Path of Exile 1 and 2 overlay
License:        MIT
URL:            %{?homepage}%{!?homepage:https://github.com/OWNER/sextant}
Source0:        %{tarball}
ExclusiveArch:  x86_64
# The binary is stripped already and has no build id for debuginfo packages.
%global debug_package %{nil}
%global __strip /bin/true
# Loaded at run time, so rpm's automatic dependency scan cannot see them.
Requires:       libwayland-client
Requires:       vulkan-loader
Recommends:     xdg-desktop-portal
Recommends:     alsa-lib

%description
Price checks, trade search and notifications, stash and sales tracking, builds
and the passive tree, a levelling guide, session statistics, map warnings and
reference sheets, drawn over the game on Wayland.

%prep
%setup -q -n sextant-%{version}-x86_64-linux

%install
mkdir -p %{buildroot}
cp -a usr %{buildroot}/usr

%files
%license /usr/share/licenses/sextant/LICENSE
%license /usr/share/licenses/sextant/NOTICE.md
%doc /usr/share/doc/sextant/README.md
%doc /usr/share/doc/sextant/70-sextant-uinput.rules
/usr/bin/sextant
/usr/share/applications/dev.sextant.Sextant.desktop
/usr/share/icons/hicolor/scalable/apps/dev.sextant.Sextant.svg
