# Project progress

The running record of what Disk Vanguard can do, what has been verified and how, and what is still open. Agents
update this file at the end of every work session. Newest entries go first in the log.

Last updated: 2026-11-26 (version 0.1, early).

## Goal

One native, memory-safe tool for monitoring, diagnosing and repairing HDDs, SSDs, NVMe drives, USB enclosures, RAID
members and NAS disks on Windows, Linux and pre-OS (UEFI and bootable Linux). It should do more than CrystalDiskInfo,
CrystalDiskMark and GSmartControl together, with a smaller footprint and a default-deny command safety gate.

## Ground rules for agents

- **Safety first.** Read [SAFETY.md](SAFETY.md) before touching `dv-safety`, `dv-transport`, `dv-tests::repair` or
  any platform writer. Never weaken default-deny. Never send a state-changing or destructive command to a real drive
  without the owner's explicit consent in the current session.
- **`unsafe`** only in `dv-win`, `dv-linux` and `preos/dv-uefi`. `ci/check.sh` enforces this.
- **No real serial numbers** in the repo: fixtures, screenshots and reports use fake or redacted serials. GUI
  screenshots are captured off-screen with `diskvanguard --redact --screenshot <png>`. Never capture the desktop.
- **Commit and push only when the owner asks.** The repository is private.
- **Before you finish:** run `bash ci/check.sh`, then update this file: the status tables, and a new log entry.

## Layout

| Path | What it is |
|---|---|
| `crates/dv-proto` | `no_std` wire formats: ATA, SCSI (SAT-12/16), NVMe, USB bridges, CSMI, Intel RST NVMe |
| `crates/dv-safety` | `no_std` command classifier, `Confirmation`, `Capability` |
| `crates/dv-transport` | `no_std` transport traits (`raw_*` versus authorized `send_*`), bridge adapters, recording fixtures |
| `crates/dv-core` | `no_std` plus `alloc`: drive model, health scoring, attribute names (29 SSD families), raw-value decoding |
| `crates/dv-win`, `crates/dv-linux` | Platform I/O (IOCTLs, SG_IO, NVMe ioctls), volumes, raw writer with system-disk and mount refusal |
| `crates/dv-detect` | Enumeration across native, CSMI, RST NVMe, RAID tools, compatibility backend and SSH remotes |
| `crates/dv-tests` | Surface scan, raw and volume benchmarks, surface repair, refresh and overwrite |
| `crates/dv-compat` | Optional smartmontools backend, and NAS disks over SSH |
| `crates/dv-raid`, `crates/dv-report`, `crates/dv-history` | RAID CLIs, HTML/JSON/Markdown reports, ring-file history |
| `apps/dv-cli` | `dvg`, the scriptable CLI ([CLI.md](CLI.md)) |
| `apps/dv-gui` | `diskvanguard`, the egui desktop app |
| `preos/dv-uefi` | Read-only UEFI application, a separate workspace (target `x86_64-unknown-uefi`) |

## Feature status

✅ done and verified · ◐ done, verified only against reference layouts or emulation · ☐ not started

| Area | Status | Notes |
|---|---|---|
| Windows detection (ATA, SMART IOCTL, SAT, SCSI, NVMe) | ✅ | Real NVMe hardware |
| Linux detection (sysfs, SG_IO, NVMe ioctl) | ◐ | Real kernel 6.18 in QEMU with emulated NVMe and AHCI; no physical Linux machine yet |
| USB NVMe bridges (JMicron, ASMedia, Realtek) | ◐ | Unit tests against reference layouts |
| Legacy USB-ATA bridges (six families) | ◐ | Unit tests only |
| CSMI (Intel RST, AMD RAID SATA members), RST NVMe | ◐ | Unit tests only |
| Hardware RAID (StorCLI/PERCCLI, SSACLI) | ◐ | Sample tool output only |
| NAS over SSH (CLI, watch, desktop list) | ◐ | Sample smartctl output only |
| macOS and BSD (through smartmontools) | ◐ | Type-checks for x86_64-apple-darwin and x86_64-unknown-freebsd in CI; not run |
| Explainable health, temperature limits | ✅ | |
| Vendor attribute names and raw decoding | ✅ | 29 SSD families built in. The smartmontools drive database is read natively when installed: 792 entries parse, every pattern compiles, about 6 ms per lookup |
| Surface scan, raw benchmark | ✅ | Windows and Linux VM |
| Volume benchmark (presets, mix, best-of-N, network shares) | ✅ | True queue depth: an I/O completion port on Windows, native AIO on Linux. On Windows, within about 0–13 % of DiskSpd run with CrystalDiskMark's arguments. Linux engine run on kernel 6.18 in QEMU |
| Self-tests (ATA, NVMe, SCSI) | ◐ | Encoders tested; started on real hardware only with consent |
| Surface repair, refresh, overwrite | ✅ | Windows VHD; Linux scsi_debug with a real MEDIUM ERROR; system and mounted disks refused |
| History, lifetime estimate, alerts, service | ✅ | |
| Reports with redaction | ✅ | |
| Desktop app, classic disk-utility layout, light and dark | ✅ | See the UI notes below |
| Pre-OS UEFI app | ◐ | Verified under OVMF in QEMU; no physical firmware yet |
| Pre-OS bootable Linux image | ◐ | `preos/linux/build.sh` remasters the Alpine standard ISO. Its kernel and initramfs boot in QEMU (NVMe and SATA disks detected; smart, surface and the repair refusal checked from the shell). The ISO remaster is not yet tested (it needs `xorriso` on Linux), and it has not run on physical hardware |
| Tray agent, e-mail alerts | ☐ | |

## Still to verify on real hardware

1. Linux on a physical PC: SATA through libata SAT, NVMe, USB enclosures.
2. The UEFI app on physical firmware: NVMe and AHCI pass-through.
3. An Intel RST or AMD RAID system: CSMI and RST NVMe.
4. Legacy USB-ATA bridges and USB NVMe bridges.
5. A real NAS over SSH.
6. macOS or BSD with smartmontools.

Cloud-session validation prompt: [LINUX-VALIDATION.md](LINUX-VALIDATION.md).

## Desktop UI notes

The desktop app follows the classic disk-utility layout: a menu bar and toolbar at the top, disk cards on the left
with partitions and NAS hosts below them, tabbed pages on the right, and a status bar at the bottom. It uses clean,
solid colours, in light and dark themes (`theme.rs` palette).

The Overview page:
- Performance and Health bars, each with a verdict word and a help icon.
- An explanation box tinted by status: green when the drive is good, yellow for a warning, red when critical.
  - For an SSD the box names the SSD values the score is based on.
  - It ends with the advice in bold.
  - For an SSD, the box also says whether the drive supports TRIM (ATA IDENTIFY word 169, NVMe ONCS bit 2).
- Power-on time and estimated remaining lifetime. SSDs show **lifetime writes**; HDDs show the start/stop count.
- A per-disk comment line, saved in the settings file under `comment.<device id>`.
- The health chart.
- The status bar shows the local date and time of the last scan.

- On Windows the TRIM line also says whether the OS sends TRIM (the NTFS `DisableDeleteNotification` setting). Chart
  dates are in local time.

- On Linux the TRIM line says whether the system trims: an enabled `fstrim.timer` or a `discard` mount option. "Off" is
  only reported under systemd, because other systems may trim from cron.

## Log

- **2026-11-26, later:** Memory and the remaining drive-database formats.
  - The desktop app now draws on the CPU (`apps/dv-gui/src/soft.rs`: a safe triangle rasterizer plus a winit,
    egui-winit and softbuffer window loop). eframe and OpenGL are gone. Private memory fell from 88 MB to 10.9 MB,
    measured side by side with CrystalDiskInfo, CrystalDiskMark and GSmartControl (table in COMPARISON.md). A frame
    takes 11–14 ms at 1280×800.
  - Off-screen captures still work: screenshots are taken from the frame buffer before it is shown.
  - Drive-database byte orders (`raw24/raw24:z54z10`, `hex64:w012345r` and so on) and the older shortcut names
    (`loadunload`, `minutes`, `10xCelsius`, `increasing` and others) are decoded. A test checks that every
    format in the real database decodes.
  - Linux TRIM status (fstrim timer or `discard` mounts) is shown in the SSD note.

- **2026-11-26:** Benchmark checked against CrystalDiskMark's engine:
  - DiskSpd 2.2 was run with CrystalDiskMark's exact arguments on the same SSD.
  - The comparison found that `benchfs` ran QnT1 as n threads and overstated RND4K Q32T1 by about 2.4×.
  - On Windows, the volume benchmark now uses true queue depth: overlapped I/O through a completion port
    (`dv_win::queued`).
  - Results now agree with DiskSpd within about 0–13 % on every profile.
  - Linux now has true queue depth too, through native AIO (`dv_linux::queued`). It was run on kernel 6.18 in QEMU,
    on a vfat volume made inside the VM.
- **2026-11-26:** Bootable Linux pre-OS image (`preos/linux`):
  - `build.sh` remasters the Alpine standard ISO, with a checksum check and an initramfs overlay holding `dvg` and
    our init.
  - Booted in QEMU: drivers loaded, both disks detected, interactive `dvg` commands checked.
- **2026-11-26:** Native drive-database support (`dv-compat::drivedb`). An installed smartmontools `drivedb.h` is
  parsed at detection and gives ATA drives:
  - their model family;
  - per-model attribute names;
  - the power-on unit;
  - firmware warnings.

  The database is not shipped and is dropped after detection. The CLI grows by about 60 KB (regex-lite).
  - The per-model raw formats are decoded too (`dv_core::rawfmt::decode_format`): packed counters, byte and word
    views, hex, time formats and tenths of a degree. These cover every format in the current database except the
    byte-order variants and a few special counters.
- **2026-11-25, latest:** The Windows TRIM setting is shown in the SSD note (`dv_detect::os_trim_enabled`). History
  chart dates are in local time.
- **2026-11-25, later:**
  - The drive model has a TRIM-support field, read from ATA IDENTIFY, NVMe ONCS and smartctl JSON.
  - The Overview page states TRIM support for SSDs, and has a per-disk comment line.
  - The status bar shows the local date and time of the last scan. `dv_detect::utc_offset_seconds` gives the
    offset on Windows and Linux.
- **2026-11-25:** The Overview page is SSD-aware. The note box is tinted by status, names the SSD values health is
  based on, and SSDs show lifetime writes instead of the start/stop count. Screenshots were recaptured. This file
  and the agent notes were added.
- **2026-11:**
  - The Linux backend was validated on kernel 6.18 in QEMU.
  - A SAT fix: CK_COND is now set only for non-data commands, because libata rejected data-in commands that had it.
  - Repair was verified against a scsi_debug MEDIUM ERROR, and repair now refuses a disk with a mounted partition.
  - The Linux partitions list was added.
- **2026-11:** UEFI pre-OS preview (NVMe and ATA pass-through, read-only), verified under OVMF.
- **2026-11:** The desktop app was rebuilt in the classic layout with light and dark themes.
- **Earlier:**
  - The core engine, safety model, CLI and history.
  - Alerts and the service.
  - USB bridges, CSMI and RAID.
  - The NAS over SSH.
  - The volume benchmark presets.
  - Surface repair, verified on a Windows VHD.
