#!/bin/sh
# Debian postinst passes "configure" and the old version. RPM %post passes the count of installed versions.
case "$1" in configure) [ -n "$2" ] || exit 0 ;; [2-9]) ;; *) exit 0 ;; esac
# A running monitor keeps executing the program file it was started from, which this upgrade just deleted.
unit=/etc/systemd/system/disk-vanguard.service
[ -d /run/systemd/system ] && [ -f "$unit" ] && [ ! -L "$unit" ] || exit 0
grep -Fxq 'Description=Disk Vanguard storage monitor' "$unit" || exit 0
grep -q '^ExecStart="\{0,1\}/usr/bin/dvg"\{0,1\} watch --interval ' "$unit" || exit 0
# Leaves a stopped monitor stopped. The upgrade itself went well, so a monitor that does not start is not its failure.
systemctl try-restart disk-vanguard.service || echo "The Disk Vanguard monitor did not restart; see: systemctl status disk-vanguard" >&2
exit 0
