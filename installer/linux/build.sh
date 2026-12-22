#!/usr/bin/env bash
# Builds the Linux packages from release binaries: a .deb, an .rpm and a portable .tar.gz.
# Usage, from the repository root: installer/linux/build.sh <version> [binary dir, default target/release]
# Needs dpkg-deb, rpmbuild and objdump. The release workflow (.github/workflows/release.yml) runs it for every v* tag.
set -euo pipefail

ver=$1
bin=${2:-target/release}
out=target/installer
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$out"

# The installed file tree, shared by all three packages.
stage=$work/stage/usr
install -Dm755 "$bin/diskvanguard" "$stage/bin/diskvanguard"
install -Dm755 "$bin/dvg" "$stage/bin/dvg"
install -Dm755 "$bin/diskvanguard-tray" "$stage/bin/diskvanguard-tray"
install -Dm644 installer/linux/diskvanguard.desktop "$stage/share/applications/diskvanguard.desktop"
for s in 16 24 32 48 64 128 256 512; do
  install -Dm644 "assets/icons/png/diskvanguard-$s.png" "$stage/share/icons/hicolor/${s}x$s/apps/diskvanguard.png"
done
install -Dm644 -t "$stage/share/doc/diskvanguard" README.md LICENSE THIRD_PARTY.md

summary="Storage health, diagnostics and benchmarking for HDDs, SSDs and NVMe"
description="Reads S.M.A.R.T. data from ATA, NVMe and SCSI drives and turns it into an explained health score, tracks
temperature and history, and runs read-only surface scans, benchmarks and self-tests. Includes the desktop app
(diskvanguard), the command line tool (dvg) and a tray agent that shows drive status in the
notification area (diskvanguard-tray)."

# Portable archive: bin/ and share/, to run in place or copy under /usr/local.
tarname=DiskVanguard-$ver-linux-x86_64
cp -a "$stage" "$work/$tarname"
tar -C "$work" -czf "$out/$tarname.tar.gz" --owner=0 --group=0 "$tarname"

# Debian / Ubuntu. The C library version comes from the newest glibc symbol the binaries use.
glibc=$(objdump -T "$bin/diskvanguard" "$bin/dvg" "$bin/diskvanguard-tray" | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -uV | tail -1)
deb=$work/deb
mkdir -p "$deb/DEBIAN"
install -m755 installer/linux/remove-monitor.sh "$deb/DEBIAN/prerm"
install -m755 installer/linux/restart-monitor.sh "$deb/DEBIAN/postinst"
cp -a "$work/stage/usr" "$deb/usr"
cat > "$deb/DEBIAN/control" <<CONTROL
Package: diskvanguard
Version: $ver
Architecture: amd64
Maintainer: Disk Vanguard contributors
Installed-Size: $(du -sk "$deb/usr" | cut -f1)
Depends: libc6 (>= $glibc), libgcc-s1 | libgcc1
Recommends: pkexec | policykit-1, libxkbcommon-x11-0
Section: admin
Priority: optional
Homepage: https://github.com/NitroDiesel/disk-vanguard
Description: $summary
$(printf '%s\n' "$description" | sed 's/^/ /')
CONTROL
dpkg-deb -Zxz --root-owner-group --build "$deb" "$out/DiskVanguard-$ver-amd64.deb"

# Fedora / RHEL / openSUSE. RPM versions cannot contain '-', so a pre-release suffix becomes '~' (sorts earlier).
rpmver=${ver//-/\~}
cat > "$work/diskvanguard.spec" <<SPEC
Name: diskvanguard
Version: $rpmver
Release: 1
Summary: $summary
License: MIT
URL: https://github.com/NitroDiesel/disk-vanguard
Recommends: polkit
%global debug_package %{nil}
%global __os_install_post %{nil}
%global _build_id_links none

%description
$description

%install
cp -a "$work/stage/." %{buildroot}/

%post
$(tail -n +3 installer/linux/restart-monitor.sh)

%preun
$(tail -n +3 installer/linux/remove-monitor.sh)

%files
/usr/bin/diskvanguard
/usr/bin/dvg
/usr/bin/diskvanguard-tray
/usr/share/applications/diskvanguard.desktop
/usr/share/icons/hicolor/*/apps/diskvanguard.png
/usr/share/doc/diskvanguard
SPEC
rpmbuild -bb --quiet --define "_topdir $work/rpm" --target x86_64 "$work/diskvanguard.spec"
cp "$work"/rpm/RPMS/x86_64/*.rpm "$out/DiskVanguard-$ver-x86_64.rpm"

ls -l "$out"
