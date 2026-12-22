<div align="center">

<img src="assets/brand/logo.jpg" alt="Disk Vanguard logo" width="560">

# Disk Vanguard

**Storage health, diagnostics and benchmarking for HDDs, SSDs, NVMe, USB enclosures and hardware RAID.**
A single native binary, written in Rust. Every device command passes a default-deny safety gate.

Windows · Linux · pre-OS edition (UEFI app and bootable Linux image, preview)

</div>

![Disk Vanguard overview](docs/images/overview.png)

## Why Disk Vanguard

Monitoring, deep S.M.A.R.T. inspection, surface testing, benchmarking, self-tests, history and alerting usually take
three or four separate programs. Disk Vanguard does all of them in one tool, built for people who want to see the
evidence behind a verdict:

- **Explainable health.** The health percentage comes with each deduction, the indicator that caused it and the
  observed value. You can check why a drive is at 92 %.
- **Native engine.** It talks to drives directly: ATA pass-through, the SMART IOCTL, SAT over SCSI, SCSI log pages,
  the NVMe protocol-specific query, the JMicron, ASMedia and Realtek USB-to-NVMe bridges, and six legacy USB-to-ATA
  bridge families. It needs no driver and no helper service.
- **Your NAS too.** `dvg remote nas` reads every disk in a Synology, QNAP, TrueNAS, Unraid or OpenMediaVault box over
  SSH, read-only. `dvg watch --remote nas` gives those disks history and alerts like local ones, and the desktop app lists them in the fleet rail.
- **Command safety.** State-changing and destructive device commands require confirmation. Surface scans and raw
  benchmarks only read the disk. Volume benchmarks create and write their own temporary file.
- **Light.** The CLI is about 0.65 MB. The background monitor runs in about 4 MB of RAM. History is a fixed-size,
  checksummed ring file per drive, so it never grows.

## Screenshots

A classic disk-utility layout. Disk cards with health and temperature bars sit on the left, with partitions and NAS hosts below them. Tabbed pages for the selected disk are on the right. There are light and dark themes (View menu, or the toolbar moon and sun).

![Dark theme](docs/images/overview-dark.png)

| | |
|---|---|
| ![S.M.A.R.T.](docs/images/smart.png) | ![Surface scan](docs/images/tests-surface.png) |
| **S.M.A.R.T.**: grouped NVMe health log, ATA attribute table or SCSI log pages | **Surface scan**: latency map, unreadable LBAs, transfer-rate curve |
| ![Benchmark](docs/images/tests-bench.png) | ![History](docs/images/history.png) |
| **Benchmark**: SEQ1M and RND4K, Q1T1, unbuffered raw-device reads | **History**: health and temperature timeline, lifetime estimate |

![Volume benchmark](docs/images/tests-volume.png)
*Volume benchmark: reads and writes at Q1 to Q32 through the file system, on any volume or network share.*

![Self-test confirmation](docs/images/selftest-confirm.png)
*A state-changing command, such as starting a self-test, runs only after you type the serial number of the target drive.*

## Features

| Area | What you get |
|---|---|
| **Detection** | SATA/PATA (ATA pass-through, SMART IOCTL), SAS/SCSI, NVMe (inbox Windows driver, Linux admin ioctl), USB SATA (SAT-12/16), USB NVMe (JMicron JMS583, ASMedia ASM236x, Realtek RTL92xx), legacy USB-ATA bridges (JMicron JM203xx, Cypress, Sunplus, I-O DATA, Logitec, Prolific), NAS and Linux servers over SSH, SATA members of Intel RST and AMD RAID volumes (CSMI), NVMe members of Intel RST/VROC volumes, hardware RAID members through StorCLI/PERCCLI or SSACLI when installed, and an optional extended compatibility backend for anything else |
| **Attributes** | Vendor attribute names for 29 SSD families (Samsung, Crucial/Micron, Intel/Solidigm, Kingston, SanDisk, WD, Seagate, SK hynix, Kioxia, …), and generic names for the rest. Raw values are decoded next to the raw number: Seagate packed error counters, temperature min/max, lifetime writes in bytes, and power-on time in the drive family's own unit. With smartmontools installed, the drive database adds per-model names, the model family and firmware warnings for thousands of hard disks and SSDs |
| **Health** | Explainable 0–100 score from reallocated/pending/uncorrectable sectors, CRC errors, spin retries, NVMe spare/wear/media errors/thermal throttling, SCSI failure prediction and wear |
| **Temperature** | Per-drive warning and critical limits (the drive's own WCTEMP/CCTEMP where reported), time above the limits, sensor list |
| **Diagnostics** | Read-only surface scan (quick 1 % or full), with a latency-bucket map and an unreadable-LBA list. Raw-device read benchmark (SEQ1M and RND4K, Q1T1). Volume benchmark with reads and writes, also on network shares: Standard, Peak and Real-world presets, custom profiles, a mixed R70/W30 test and best-of-N runs. Surface repair (rewrites only unreadable sectors), refresh (read, write back, verify) and verified overwrite, all behind the typed serial and refused on the system disk. ATA, NVMe and SCSI self-tests (short, extended, abort) behind serial confirmation, with status and result log |
| **History** | Ring file per drive with per-record CRC-32. Health and temperature timeline. Lifetime estimate from a robust trend fit |
| **Alerts** | Health drop, status change, new problem sectors, temperature over limit. Delivered to a webhook (Slack, Discord, Teams, ntfy, any JSON endpoint) or to your own command |
| **Service** | `dvg service install` registers a boot-time monitor: a SYSTEM scheduled task on Windows, a hardened systemd unit on Linux. It leaves sleeping hard disks asleep unless you [choose otherwise](docs/CLI.md#sleeping-hard-disks) |
| **Tray agent** | `diskvanguard-tray` shows the monitor's latest results in the notification area: an icon coloured by the worst drive state with the hottest drive's temperature on it, one line per drive in the tooltip and menu, and a desktop notification when something gets worse. It runs as the signed-in user and never touches drives. Windows 10 and 11, and Linux desktops with StatusNotifierItem support (KDE Plasma, Xfce, Cinnamon, MATE, LXQt; GNOME with the AppIndicator extension) |
| **Reports** | Self-contained HTML, JSON or Markdown, with optional serial redaction for sharing |
| **Interfaces** | Desktop GUI (`diskvanguard`), a tray agent (`diskvanguard-tray`) and a scriptable CLI (`dvg`) with JSON output |

## Install

Download from [Releases](https://github.com/NitroDiesel/disk-vanguard/releases):

| System | File |
|---|---|
| Windows 10 and 11 (64-bit) | `DiskVanguard-<version>-setup-x64.exe`, or the portable `.zip` |
| Ubuntu, Debian, Linux Mint, Pop!_OS | `DiskVanguard-<version>-amd64.deb`: `sudo apt install ./DiskVanguard-<version>-amd64.deb` |
| Fedora, RHEL, openSUSE | `DiskVanguard-<version>-x86_64.rpm`: `sudo dnf install ./DiskVanguard-<version>-x86_64.rpm` |
| Any other 64-bit Linux | `DiskVanguard-<version>-linux-x86_64.tar.gz`: unpack and run `bin/diskvanguard`, or copy `bin` and `share` under `/usr/local` |

The Linux packages need glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36, RHEL 10 and later). They add Disk
Vanguard to the application menu and put `dvg` on the path. The Windows files are not code-signed yet, so SmartScreen
may warn; choose **More info**, then **Run anyway**.

For drive status in the notification area, tick **Show drive status in the notification area** in the Windows
installer; it also sets up the background monitor the tray reads from. On Linux, run `sudo dvg service install` once,
then start `diskvanguard-tray` and tick **Start at login** in its menu. If the monitor is not running, the tray icon is
grey and its menu offers to set it up.

## Quick start

```text
dvg list                       # every drive, with bus, transport, temperature and health
dvg info 0                     # identity, explainable health, temperature, power-on time
dvg smart 0                    # raw S.M.A.R.T. / NVMe health log / SCSI log values
dvg surface 0 --quick          # read-only surface scan
dvg bench 0                    # SEQ1M + RND4K raw read benchmark
dvg benchfs D:\ --size 1024    # volume benchmark: reads and writes, Q1 to Q32
dvg benchfs D:\ --preset peak --mix 70 --runs 3
dvg remote admin@nas --sudo    # every disk in a NAS, over SSH
dvg selftest 0 short --confirm <SERIAL>
dvg watch --interval 300 --webhook https://ntfy.sh/my-disks
dvg report --format html --out disks.html --redact
```

Raw device access needs Administrator rights on Windows or root on Linux. The desktop app asks for them every time it
starts: the UAC prompt on Windows, the system password prompt (polkit) on Linux. If you decline, it does not start.
Without them, the `dvg` command still lists drives from the OS descriptor, and tells you what is missing.

Every command is described in [docs/CLI.md](docs/CLI.md).

## Build

```text
cargo build --release            # target/release/dvg(.exe) and target/release/diskvanguard(.exe)
cargo test --workspace
bash ci/check.sh                 # tests, clippy -D warnings, no_std core, unsafe confinement, Linux type-check
```

You need Rust 1.88 or newer. The GUI is `egui`, drawn on the CPU by a small built-in renderer and shown band by band
through GDI on Windows (`softbuffer` elsewhere), so it loads no GPU driver: about 6–7 MB private memory on Windows.

## Documentation

- [Architecture](docs/ARCHITECTURE.md): crates, probe pipeline, data flow
- [Safety model](docs/SAFETY.md): command classes, capabilities, what is and is not allowed
- [CLI reference](docs/CLI.md)
- [Comparison](docs/COMPARISON.md): Disk Vanguard compared with CrystalDiskInfo, CrystalDiskMark and GSmartControl

## Status

**[Disk Vanguard 0.6.0](docs/releases/v0.6.0.md)** includes the fixes from the
[December 22 review](docs/REVIEW-2026-12-22.md): the monitor leaves sleeping hard disks asleep, upgrades work while the
monitor and tray run, and refresh no longer stops in the middle of a block on a failing disk.
[0.5.0](docs/releases/v0.5.0.md) brought the fixes from the [December 20 review](docs/REVIEW-2026-12-20.md); avoid
repair, refresh and overwrite on valuable disks with v0.4.0. Repair can destroy recoverable data.

Desktop commands and webhooks need activation each session. For unattended alerts, use
`dvg service install --webhook-stdin` with a URL supplied on standard input. Reports exported by the Linux
desktop app as root go to `/var/lib/disk-vanguard/reports` by default. Read the [alert privacy notes](docs/CLI.md#alerts)
before configuring webhooks.

The [follow-up validation](docs/REVIEW-2026-12-20.md#follow-up-validation) covers the revised writer,
multiple NVMe namespaces, USB mass storage and Linux session D-Bus. The earlier checks below predate it.

- **Windows:** verified on real NVMe hardware.
- **Linux:** verified on a real Linux kernel (Alpine 3.24, kernel 6.18) in a VM with emulated NVMe and AHCI SATA disks.
  - The run covered detection through sysfs, NVMe admin ioctls, SAT over SG_IO with the full S.M.A.R.T. table, the O_DIRECT
    volume benchmark, and refresh and repair through the O_EXCL writer.
  - With scsi_debug, the surface scan found a real kernel MEDIUM ERROR, and repair isolated exactly the failing LBAs
    4660–4669 and wrote only to them. Repair also refused a disk with a mounted partition.
  - That run found and fixed a SAT bug: CK_COND was set on data-in commands, which libata rejects.
  - It has not yet been run on physical Linux hardware.
- **USB bridges, RAID, CSMI and NAS:** the bridge, CSMI, RAID-tool, SSH and compatibility paths are covered by unit tests against
  reference layouts and sample tool output. They have not yet been run against real bridges, controllers or NAS units.

Reports from other hardware are very welcome.

### Needs testing

Everything below is implemented and covered by unit tests or virtual machines, but has not yet been run on the real
thing:

- [ ] **Linux on a physical PC:** SATA through libata SAT, SAS, NVMe including multipath, and USB enclosures, also as
      the monitor opens them (read-only). A cloud test run on Linux is planned; the prompt is in
      [docs/LINUX-VALIDATION.md](docs/LINUX-VALIDATION.md).
- [ ] **A hard disk that spins down:** that the monitor leaves it asleep and shows it as asleep (new in 0.6.0).
- [ ] **A drive that really fails, or is unplugged, during a surface scan or a refresh.** So far only simulated disks
      and a virtual disk detached during a scan were used.
- [ ] **A SAS drive** on the S.M.A.R.T. page.
- [ ] **The Windows installer by hand:** upgrading over a released version while its tray runs, and going back in
      the installer before installing.
- [ ] **The desktop app on a graphical Linux desktop**, and moved between monitors with different scaling.
- [ ] **Intel RST or AMD RAID:** SATA members through CSMI, and NVMe members of RST and VROC volumes.
- [ ] **Real USB bridges:** legacy USB-ATA bridges (JMicron, Cypress, Sunplus, I-O DATA, Logitec, Prolific) and USB
      NVMe bridges (JMicron, ASMedia, Realtek).
- [ ] **A real NAS** read over SSH (Synology, QNAP, TrueNAS, Unraid, OpenMediaVault).
- [ ] **Physical boots** of the UEFI app (`preos/dv-uefi`) and the bootable Linux image (`preos/linux`) on real
      firmware, not only QEMU.
- [ ] **macOS or BSD** with smartmontools installed.
- [ ] **The tray agent on a Linux desktop** (KDE Plasma, GNOME with the AppIndicator extension, Xfce), with the
      monitor service writing to `/var/lib/disk-vanguard`.

To help, run `dvg list`, `dvg info N` and `dvg report --format md --redact` on the hardware, then open an issue with
the redacted report. Review the output before posting. The other two commands can display serial numbers.
Even read-only tests can stress a failing disk.

### Pre-OS edition (preview)

`preos/dv-uefi` is a read-only UEFI application. It lists every NVMe and SATA drive the firmware reaches, with model,
size, temperature, health and the reasons behind the score, without any operating system. It uses the same
`no_std` engine and safety classifier as the desktop app, through the firmware's NVMe and ATA pass-through
protocols.

```text
rustup target add x86_64-unknown-uefi
cd preos/dv-uefi && cargo build --release      # target/x86_64-unknown-uefi/release/dvg-uefi.efi (~70 KB)
```

To run it, copy the file to a FAT32 USB stick as `EFI/BOOT/BOOTX64.EFI` and boot from the stick. Secure Boot must be
off, because the binary is unsigned. You can also start it from a UEFI shell. To try it in QEMU:
`qemu-system-x86_64 -bios OVMF.fd -drive format=raw,file=fat:rw:<folder with EFI/BOOT/BOOTX64.EFI>`.

Verified by booting it under OVMF (edk2 UEFI firmware) in QEMU. It listed a virtual NVMe controller and two AHCI SATA disks, read their identity and health data through the firmware's NVMe and ATA pass-through, and printed health and temperature. It has not yet been run on a physical machine's firmware.

### Bootable Linux image (preview)

`preos/linux/build.sh` builds `diskvanguard-preos.iso`. It is the Alpine Linux standard ISO with the static `dvg`
and a small init added to its initramfs. The ISO boots on BIOS and UEFI machines, from a CD or from a USB stick
written with `dd`, Rufus or Ventoy. At boot it:

- loads the storage drivers (SATA/AHCI, NVMe, USB, virtio, and common SAS/RAID HBAs);
- prints the health of every disk;
- leaves you at a shell with `dvg`.

No disk is mounted, so surface repair can also work on the disk that normally holds the operating system. It still
runs only after you type the disk's serial number. Building needs Linux with `cpio`, `gzip` and `xorriso`; see
[preos/linux/README.md](preos/linux/README.md).

Verified by booting its kernel and initramfs in QEMU with an NVMe disk and a SATA disk:

- both disks were listed with their health;
- `dvg smart`, a read-only surface scan and the repair confirmation check worked from the shell;
- a wrong serial was refused with nothing written.

It has not yet been run on physical hardware.

### Coming soon

- E-mail alerts.

## License

Licensed under the [MIT License](LICENSE). See
[THIRD_PARTY.md](THIRD_PARTY.md) for the fonts, the icons and the reference implementations.
