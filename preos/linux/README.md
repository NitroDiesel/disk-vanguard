# Bootable Linux image

`build.sh` turns the Alpine Linux standard ISO into `diskvanguard-preos.iso`. It adds the static `dvg` and the
`init` script from this folder to the ISO's initramfs, and keeps the ISO's own BIOS (ISOLINUX) and UEFI (GRUB) boot
loaders.

```text
sudo apt install cpio xorriso            # or your distribution's packages
rustup target add x86_64-unknown-linux-musl
bash preos/linux/build.sh                # target/preos-linux/diskvanguard-preos.iso
```

To build without Rust, set `DVG_BIN=/path/to/static/dvg`. To build from a specific Alpine release, set
`ALPINE=v3.24`. The script checks the ISO's SHA-256 against Alpine's release manifest.

## Using it

Write the ISO to a USB stick with `dd`, Rufus (DD mode) or Ventoy, and boot from it. Secure Boot must be off. At
boot it:

1. loads the drivers for SATA/AHCI, NVMe, USB storage, virtio and common SAS and RAID HBAs (mpt3sas, megaraid_sas,
   hpsa, isci);
2. prints `dvg list` and `dvg info` for every disk;
3. leaves you at a shell.

Nothing is mounted and nothing is written until you run a command that writes, and every such command asks for the
disk's serial number. Use `poweroff -f` or `reboot -f` to leave.

## How it works

The Linux kernel accepts several concatenated cpio archives as its initramfs, and a later file replaces an earlier one
with the same name. The build:

1. extracts Alpine's `initramfs-lts`;
2. appends a small archive holding `/init` (this folder's script) and `/usr/bin/dvg`;
3. maps the result back into the ISO with `xorriso -boot_image any replay`.

Alpine's kernel and drivers are used unchanged. Alpine is MIT-licensed, and its kernel and packages are under their
own licences, which apply to the ISO.
