#!/usr/bin/env bash
# Builds the Disk Vanguard pre-OS Linux image: the Alpine Linux standard ISO with `dvg` and our /init added to its
# initramfs. The result boots on BIOS and UEFI machines (the ISO's own ISOLINUX and GRUB loaders are kept) from a CD
# or, written with `dd` / Rufus / Ventoy, from a USB stick.
#
# Needs: bash, curl, sha256sum, cpio, gzip, xorriso; and either Rust with the x86_64-unknown-linux-musl target or
# DVG_BIN=/path/to/static/dvg.
# Environment: OUT (default target/preos-linux), ALPINE (release branch, default latest-stable), DVG_BIN.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
out=${OUT:-$root/target/preos-linux}
branch=${ALPINE:-latest-stable}
base="https://dl-cdn.alpinelinux.org/alpine/$branch/releases/x86_64"

for tool in curl sha256sum cpio gzip xorriso; do
    command -v "$tool" >/dev/null || { echo "missing tool: $tool" >&2; exit 1; }
done
mkdir -p "$out/cache"

# 1. Alpine standard ISO, checked against the release manifest.
curl -fsSL "$base/latest-releases.yaml" -o "$out/cache/latest-releases.yaml"
iso_name=$(grep -o 'alpine-standard-[0-9.]*-x86_64\.iso' "$out/cache/latest-releases.yaml" | head -1)
sha=$(awk -v f="$iso_name" '$1 == "file:" && $2 == f { hit = 1 } hit && $1 == "sha256:" { print $2; exit }' "$out/cache/latest-releases.yaml")
[ -n "$iso_name" ] && [ -n "$sha" ] || { echo "could not read the Alpine release manifest" >&2; exit 1; }
iso="$out/cache/$iso_name"
[ -f "$iso" ] || curl -fL "$base/$iso_name" -o "$iso"
echo "$sha  $iso" | sha256sum -c --quiet || { echo "checksum mismatch for $iso_name" >&2; rm -f "$iso"; exit 1; }

# 2. A static dvg.
bin=${DVG_BIN:-}
if [ -z "$bin" ]; then
    (cd "$root" && cargo build --release -p dv-cli --target x86_64-unknown-linux-musl)
    bin="$root/target/x86_64-unknown-linux-musl/release/dvg"
fi
file "$bin" 2>/dev/null | grep -q 'statically linked\|static-pie' || echo "warning: $bin may not be static" >&2

# 3. Overlay archive: later cpio members replace earlier ones, so our /init takes over from Alpine's.
overlay="$out/overlay"
rm -rf "$overlay"
mkdir -p "$overlay/usr/bin"
install -m 0755 "$here/init" "$overlay/init"
install -m 0755 "$bin" "$overlay/usr/bin/dvg"
(cd "$overlay" && find . -mindepth 1 | LC_ALL=C sort | cpio -o -H newc -R 0:0 --quiet | gzip -9n) >"$out/overlay.cpio.gz"

# 4. Alpine's kernel and initramfs, plus ours appended.
xorriso -osirrox on -indev "$iso" -extract /boot/initramfs-lts "$out/initramfs-alpine" -extract /boot/vmlinuz-lts "$out/vmlinuz-lts" >/dev/null 2>&1
chmod u+w "$out/initramfs-alpine" "$out/vmlinuz-lts"
cat "$out/initramfs-alpine" "$out/overlay.cpio.gz" >"$out/initramfs-dvg"

# 5. The ISO with the new initramfs; the boot records are replayed from the original.
rm -f "$out/diskvanguard-preos.iso"
xorriso -indev "$iso" -outdev "$out/diskvanguard-preos.iso" \
    -map "$out/initramfs-dvg" /boot/initramfs-lts \
    -boot_image any replay >/dev/null 2>&1
ls -l "$out/diskvanguard-preos.iso" "$out/vmlinuz-lts" "$out/initramfs-dvg"
echo "Test it: qemu-system-x86_64 -m 1024 -cdrom $out/diskvanguard-preos.iso"
