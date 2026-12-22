#!/usr/bin/env bash
# Runs the package scripts against copies of the units each version wrote, in a temporary folder with a stand-in for
# systemctl. Needs no Linux host and no rights.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
mkdir -p "$root/etc/systemd/system" "$root/run/systemd/system" "$root/bin"
printf '#!/bin/sh\necho "$*" >> "%s/calls"\n' "$root" > "$root/bin/systemctl"
chmod +x "$root/bin/systemctl"
for s in remove restart; do
  sed -e "s|/etc/|$root/etc/|g" -e "s|/run/|$root/run/|g" "installer/linux/$s-monitor.sh" > "$root/$s"
done
unit=$root/etc/systemd/system/disk-vanguard.service
webhook=$root/etc/disk-vanguard-webhook

# run <script> <ExecStart value> <args>: sets `calls` to what systemctl was asked, and `left` to whether the unit stayed.
run() {
  printf '[Unit]\nDescription=Disk Vanguard storage monitor\n\n[Service]\nExecStart=%s\n' "$2" > "$unit"
  : > "$webhook"; : > "$root/calls"
  PATH="$root/bin:$PATH" sh "$root/$1" "${@:3}"
  calls=$(tr '\n' ';' < "$root/calls")
  left=no; if [ -e "$unit" ] && [ -e "$webhook" ]; then left=yes; elif [ -e "$unit" ] || [ -e "$webhook" ]; then left=partly; fi
}
expect() { [ "$1" = "$2" ] || { echo "line ${BASH_LINENO[0]}: expected '$2', got '$1'"; exit 1; }; }

new='"/usr/bin/dvg" watch --interval 600'
old='/usr/bin/dvg watch --interval 600 --webhook https://hooks.example/x'
for u in "$new" "$old"; do
  for arg in remove 0; do
    run remove "$u" "$arg"
    expect "$left" no; expect "$calls" "disable --now disk-vanguard.service;daemon-reload;"
  done
  run remove "$u" upgrade; expect "$left" yes; expect "$calls" ""
  run restart "$u" configure 0.4.0; expect "$left" yes; expect "$calls" "try-restart disk-vanguard.service;"
  run restart "$u" 2; expect "$calls" "try-restart disk-vanguard.service;"
  # A first installation.
  run restart "$u" configure ""; expect "$calls" ""
  run restart "$u" 1; expect "$calls" ""
done
# A portable copy elsewhere, and a program with a similar name, are not the package's.
for u in '"/opt/dv/dvg" watch --interval 600' '/usr/bin/dvg-custom watch --interval 600'; do
  run remove "$u" remove; expect "$left" yes; expect "$calls" ""
  run restart "$u" configure 0.4.0; expect "$calls" ""
done
for s in remove restart; do sh -n "installer/linux/$s-monitor.sh"; done
