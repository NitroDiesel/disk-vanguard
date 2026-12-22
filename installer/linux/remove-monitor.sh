#!/bin/sh
# Debian prerm passes "remove". RPM %preun passes 0 on final removal and a positive count on upgrade.
case "$1" in remove|0) ;; *) exit 0 ;; esac
unit=/etc/systemd/system/disk-vanguard.service
# Leave custom units and separately installed portable copies alone.
[ -f "$unit" ] && [ ! -L "$unit" ] || exit 0
grep -Fxq 'Description=Disk Vanguard storage monitor' "$unit" || exit 0
# Version 0.4.0 wrote the program without quotes.
grep -q '^ExecStart="\{0,1\}/usr/bin/dvg"\{0,1\} watch --interval ' "$unit" || exit 0
if [ -d /run/systemd/system ]; then
    systemctl disable --now disk-vanguard.service || exit 1
else
    link=/etc/systemd/system/multi-user.target.wants/disk-vanguard.service
    if [ -L "$link" ] && [ "$(readlink -f "$link")" = "$unit" ]; then
        rm -f "$link" || exit 1
    fi
fi
rm -f "$unit" /etc/disk-vanguard-webhook || exit 1
if [ -d /run/systemd/system ]; then systemctl daemon-reload || exit 1; fi
exit 0
