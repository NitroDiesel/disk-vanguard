# Linux validation run

A prompt for a Claude Code cloud session, or any Linux machine with an agent. It validates the Linux backend on a real
kernel. Paste everything below the line.

---

You are validating the Linux backend of Disk Vanguard, a Rust storage-health tool.
Repository: https://github.com/NitroDiesel/disk-vanguard (private; use the session's GitHub access), branch `main`.

Hard rules:
- **Never write to any block device.** Do not run `dd`, `mkfs`, `wipefs`, `hdparm` or `nvme format`, and do not use
  any `dvg selftest … --confirm` command.
- Only the read-only commands listed below may touch disks. `dvg benchfs` writes only its own temporary file inside
  the directory you give it; use `/tmp`.
- Do not commit or push anything. Report results only.

Steps:
1. Record the environment: `uname -a`, `cat /etc/os-release`, `id`, `lsblk -o NAME,TYPE,SIZE,MODEL,TRAN,ROTA`,
   `ls -l /sys/block`, and whether `/dev/sg*` and `/dev/nvme*` exist.
2. Install Rust 1.88 or newer (`rustup` or the distro package) and build tools. Clone the repository.
3. Run `cargo test --workspace --exclude dv-gui` and report the pass and fail counts. Then run
   `cargo clippy --workspace --exclude dv-gui -- -D warnings`.
4. Run `cargo build --release -p dv-cli`, then, as the current user and again with `sudo` if it is available:
   - `./target/release/dvg list`
   - `./target/release/dvg json`
   - `./target/release/dvg info`
   - `./target/release/dvg smart`
   - `./target/release/dvg benchfs /tmp --size 256 --seconds 3`
   - `./target/release/dvg report --format md --redact`
   - `./target/release/dvg watch --once` with `DVG_DATA=/tmp/dvg-data`, then `./target/release/dvg history 0`
5. If you are root and the kernel allows it, try a real SCSI target with no hardware risk:
   `sudo modprobe scsi_debug dev_size_mb=64 && sleep 1 && lsblk`. Then run `dvg list`, `dvg smart` and
   `dvg surface <N> --quick` against the scsi_debug disk only. That exercises SG_IO, INQUIRY, READ CAPACITY, log pages
   and the O_DIRECT surface reader. Remove it afterwards with `sudo modprobe -r scsi_debug`. If modprobe is not
   permitted, say so and continue.
5b. Repair against a real medium error (root and scsi_debug required). This writes **only** to the scsi_debug RAM disk:
   - Load it with an unreadable sector: `sudo modprobe scsi_debug dev_size_mb=64 opts=2`. With `opts=2`, reads of
     sector 0x1234 (4660) return MEDIUM ERROR. Then `sleep 1`, and find its drive number `N` with `dvg list`. Its model
     is `scsi_debug`. Check the number twice before writing.
   - `sudo ./target/release/dvg surface N`: it must report an unreadable block near LBA 4660.
   - `sudo ./target/release/dvg repair N repair --confirm <serial or DRIVE<N>-<MiB>MB as printed>`: it must list LBA
     4660 as repaired or unrepairable. scsi_debug may keep failing the sector after the write, which is fine; report
     what happened. Every other sector must be untouched.
   - `sudo ./target/release/dvg repair N refresh --confirm …`: report the counts.
   - Try the same `repair` against a mounted or system disk with its correct serial. It must be refused with
     "in use", and nothing may be written.
   - Unload with `sudo modprobe -r scsi_debug`.
6. Check the detection path on whatever disks the VM has (virtio, NVMe, xvd, nvme-emulated):
   - Does every whole disk appear?
   - Are the model, serial and capacity right compared with `lsblk`/sysfs?
   - Does the `via` column show the transport you would expect?
   - Are the notes explanatory, not panics?
7. Report:
   - Environment summary.
   - Test, clippy and build results.
   - The full output of each command.
   - Every panic, crash, wrong value or confusing message, with the exact command.
   - For each bug, the suspected file and line, and a proposed fix as a diff. Don't apply it.

Expected: on virtual disks without SMART, Disk Vanguard lists the drive from sysfs (`via sysfs`) or SCSI
(`via scsi`) with a note, never a panic. Anything else is a bug worth reporting.
