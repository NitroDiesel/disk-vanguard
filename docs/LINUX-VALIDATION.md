# Linux validation run

This is a prompt for a Claude Code cloud session, or for any Linux machine with an agent. It validates the Linux
backend, the desktop app build and the pre-OS UEFI app on a real kernel. Paste everything below the line.

---

You are validating Disk Vanguard, a Rust storage-health tool, on Linux.
- Repository: https://github.com/NitroDiesel/disk-vanguard. It is private; use the session's GitHub access. Use branch
  `main`.
- Read `docs/PROGRESS.md` and `docs/SAFETY.md` first. They say what is done, what is already verified and the safety
  rules.
- An earlier run on a QEMU VM with Alpine 3.24 and kernel 6.18 passed. It found one SAT bug, which is fixed in commit
  `eec5df0`: CK_COND was set on data-in commands. A cloud run on Ubuntu 24.04 (Firecracker, virtio disks) found nine
  smaller bugs, fixed afterwards (see the PROGRESS log). This run checks a different kernel and distribution, and any
  real disks this machine has.

Hard rules:
- **Never write to any real block device.** Do not run `dd`, `mkfs`, `wipefs`, `hdparm --security-*`, `nvme format`
  or `nvme sanitize`, and do not use any `dvg selftest … --confirm` command.
- `dvg repair` may run only against a `scsi_debug` RAM disk you created yourself (step 6).
- `dvg benchfs` writes only its own temporary file. Point it at `/tmp`.
- Do not commit or push. Report results only.

Steps:
1. **Environment.** Record:
   - `uname -a`, `cat /etc/os-release`, `id`, `nproc`, `free -m`
   - `lsblk -o NAME,TYPE,SIZE,MODEL,SERIAL,TRAN,ROTA`, `ls -l /sys/block`
   - Whether `/dev/sg*` and `/dev/nvme*` exist.
   - Whether this is a VM or a container: `systemd-detect-virt`, or `/proc/1/cgroup`.

   Redact disk serials in your report.
2. **Toolchain.** Install Rust 1.88 or newer and the build tools. For the GUI check, also install `pkg-config`,
   `libx11-dev`, `libxkbcommon-dev`, `libwayland-dev` and `libgl1-mesa-dev`, or your distribution's equivalents.
   Clone the repository.
3. **Tests.**
   - `cargo test --workspace --exclude dv-gui`. Report the pass and fail counts.
   - `cargo clippy --workspace --exclude dv-gui -- -D warnings`
   - `cargo clippy -p dv-gui -- -D warnings`. Only checks that the desktop app compiles on Linux; do not launch it.
   - `bash ci/check.sh`. Report which steps pass or are skipped.
4. **CLI.** Run `cargo build --release -p dv-cli`. Then run each command below as the current user, and again with
   `sudo` if you have it:
   - `./target/release/dvg list`
   - `./target/release/dvg json`
   - `./target/release/dvg info`
   - `./target/release/dvg smart`
   - `./target/release/dvg benchfs /tmp --size 256 --seconds 3`
   - `./target/release/dvg benchfs /tmp --preset peak --size 128 --seconds 2 --mix 70`
   - `./target/release/dvg report --format md --redact`
   - With `DVG_DATA=/tmp/dvg-data`: `./target/release/dvg watch --once`, then `./target/release/dvg history 0`
5. **Real disks**, read-only. For every whole disk this machine has (virtio, NVMe, xvd, SATA, USB):
   - Does it appear in the list?
   - Are the model, serial and capacity right compared with `lsblk` and sysfs?
   - Does the `via` column show the transport you would expect?
   - If the disk reports S.M.A.R.T. or an NVMe health log, check the values against `smartctl -x` or `nvme smart-log`
     where those tools are available.
   - Run `sudo dvg surface <N> --quick` on one non-system disk, if there is one. It is read-only.

   Notes must be explanatory, never panics.
6. **SCSI path and repair, on a RAM disk only.** You need root and permission to run `modprobe`; if you do not have
   them, say so and skip this step.
   - Load the disk: `sudo modprobe scsi_debug dev_size_mb=64 opts=2`. With `opts=2`, reads of LBA 4660 return a
     MEDIUM ERROR.
   - Find the disk's number `N` with `dvg list`. Its model is `scsi_debug`. **Check the number twice before you
     write anything.**
   - `sudo dvg smart N`
   - `sudo dvg surface N`: it must report an unreadable block near LBA 4660.
   - `sudo dvg repair N repair --confirm <serial, or DRIVE<N>-<MiB>MB as printed>`: it must write only around LBA
     4660. It is fine if scsi_debug keeps failing that sector.
   - `sudo dvg repair N refresh --confirm …`: report the counts and mismatches.
   - Run `repair` against a mounted or system disk, with its correct serial. It must be refused as "in use", and
     nothing may be written.
   - Unload the module: `sudo modprobe -r scsi_debug`.
7. **Pre-OS UEFI app** (optional; needs `qemu-system-x86_64` and OVMF from the `ovmf` package):
   - Build it: `rustup target add x86_64-unknown-uefi && (cd preos/dv-uefi && cargo build --release)`.
   - Copy `target/x86_64-unknown-uefi/release/dvg-uefi.efi` to `esp/EFI/BOOT/BOOTX64.EFI`.
   - Create an empty virtual NVMe disk: `qemu-img create -f qcow2 nvme.qcow2 1G`.
   - Boot it headless:
     `timeout 90 qemu-system-x86_64 -nographic -m 512 -bios /usr/share/ovmf/OVMF.fd -drive format=raw,file=fat:rw:esp -drive if=none,id=nv,file=nvme.qcow2 -device nvme,drive=nv,serial=FAKE0001`
   - Report what it prints. It should list the NVMe disk with a size, a temperature and a health percentage.
8. **Bootable Linux image** (optional; needs root for package installs, `xorriso`, `cpio` and QEMU):
   - Run `bash preos/linux/build.sh`. It downloads the Alpine standard ISO, checks its SHA-256 checksum, and writes
     `target/preos-linux/diskvanguard-preos.iso`.
   - Create a second empty disk, `qemu-img create -f qcow2 sata.qcow2 512M`, next to the `nvme.qcow2` from step 7.
   - Boot the kernel and initramfs headless, with both disks attached:
     `timeout 120 qemu-system-x86_64 -m 1024 -nographic -kernel target/preos-linux/vmlinuz-lts -initrd target/preos-linux/initramfs-dvg -append console=ttyS0 -drive if=none,id=nv,file=nvme.qcow2 -device nvme,drive=nv,serial=FAKE0001 -drive file=sata.qcow2,if=ide,format=qcow2`
     It must list both disks with their health and end at a `/ #` prompt.
   - Boot the ISO itself, BIOS first and then UEFI (`-bios /usr/share/ovmf/OVMF.fd`):
     `qemu-system-x86_64 -m 1024 -cdrom target/preos-linux/diskvanguard-preos.iso -display none -monitor stdio`.
     After about 60 s, type `screendump boot.ppm` in the monitor and view the image. It should show the same disk
     summary.
9. **Report:**
   - An environment summary.
   - The test, clippy and build results.
   - The full output of each command.
   - Every panic, crash, wrong value or confusing message, with the exact command that produced it.
   - For each bug, the suspected file and line, and a proposed fix as a diff. Do not apply it.
   - A short "what this run verified" list, in the style of the status table in `docs/PROGRESS.md`, so the owner
     can copy it into that file.

Expected: on virtual disks without S.M.A.R.T., Disk Vanguard lists the drive through sysfs (`via sysfs`) or SCSI
(`via scsi`) with a note, and never panics. Anything else is a bug worth reporting.
