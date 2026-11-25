# Comparison

Disk Vanguard aims to replace a combined CrystalDiskInfo + CrystalDiskMark + GSmartControl setup with one tool. This
page shows where it already does that, and where those mature tools are still ahead.

✅ supported · ◐ partial · — not available

| Capability | Disk Vanguard | CrystalDiskInfo | CrystalDiskMark | GSmartControl |
|---|---|---|---|---|
| Windows | ✅ | ✅ | ✅ | ✅ |
| Linux | ✅ verified on a real Linux kernel (Alpine 3.24, kernel 6.18) with emulated NVMe and AHCI SATA disks: detection, NVMe health, SAT S.M.A.R.T., volume benchmark, refresh, repair against a real kernel MEDIUM ERROR (scsi_debug), and the mounted-disk refusal. Not yet run on physical Linux hardware | — | — | ✅ |
| macOS / BSD | ◐ through an installed smartmontools (builds for macOS, not yet run on a Mac or BSD) | — | — | ✅ |
| ATA / SATA S.M.A.R.T. | ✅ native | ✅ native | — | ✅ via smartctl |
| NVMe health log | ✅ native | ✅ native | — | ✅ via smartctl |
| SAS / SCSI log pages | ✅ native | ◐ | — | ✅ via smartctl |
| USB SATA (SAT) | ✅ | ✅ | — | ✅ |
| USB NVMe bridges | ✅ JMicron, ASMedia, Realtek | ✅ | — | ✅ via smartctl |
| Legacy USB-ATA bridges (JMicron 203xx, Cypress, Sunplus, I-O DATA, Logitec, Prolific) | ◐ implemented to reference layouts, not yet run on real bridges | ✅ | — | ◐ some, via smartctl |
| Hardware RAID members | ◐ via StorCLI/PERCCLI/SSACLI if installed | ◐ MegaRAID, CSMI, Intel RST | — | ◐ via smartctl device types |
| SATA members behind Intel RST / AMD RAID (CSMI) | ◐ native, built to the CSMI layout, not yet run on an RST system | ✅ | — | — |
| NVMe members of Intel RST / VROC volumes | ◐ native (`IntelNvm` pass-through), not yet run on an RST system | ✅ | — | — |
| NAS disks (Synology, QNAP, TrueNAS, Unraid, OMV) | ✅ over SSH, read-only, with history and alerts | — | — | — |
| Explainable health score (each deduction shown) | ✅ | — Good/Caution/Bad | — | — |
| Temperature limits from the drive (WCTEMP/CCTEMP) | ✅ | ◐ | — | — |
| Self-tests (short / extended / abort, results log) | ✅ behind serial confirmation | — | — | ✅ |
| Surface scan (latency map, unreadable LBAs) | ✅ read-only | — | — | — |
| Surface repair, refresh (read-write-read), verified overwrite | ✅ CLI and desktop app, serial-gated, system disk refused. Run for real on an attached virtual disk: overwrite and refresh verified with 0 mismatches, and refresh under a live NTFS volume kept a 4 MiB file hash-identical with a clean chkdsk. Repair of truly bad sectors is tested on a simulated failing disk only | — | — | — |
| Raw-device read benchmark | ✅ SEQ1M / RND4K Q1T1 | — | — | — |
| Volume benchmark, reads and writes | ✅ Standard, Peak and Real-world presets, any custom SEQ/RND QnTn profile | — | ✅ | — |
| Mixed read/write test, best-of-N runs | ✅ R70/W30 (any ratio in the CLI), 1–9 runs | — | ✅ | — |
| Benchmark a network share | ✅ | — | ✅ | — |
| History and lifetime estimate | ✅ ring file, trend fit | ◐ graphs | — | — |
| Alerts | ✅ webhook (Slack/Discord/Teams/ntfy) and custom command | ✅ mail, sound, event log | — | — |
| Boot-time background monitor | ✅ scheduled task / systemd | ✅ resident tray | — | — |
| Reports | ✅ HTML / JSON / Markdown, serial redaction | ◐ text copy | ◐ text copy | ◐ text output |
| Scriptable CLI with JSON | ✅ `dvg` | — | — | ◐ smartctl itself |
| Default-deny command safety gate | ✅ | — | — | — |
| Memory-safe implementation | ✅ Rust, `unsafe` only in FFI crates | — C++ | — C++ | — C++ |
| Vendor attribute names | ✅ 29 SSD vendor families built in. Per-model names, family, power-on unit and firmware warnings for every drive in the smartmontools drive database, read natively when smartmontools is installed | ✅ | — | ✅ smartmontools drivedb, per model |
| Raw-value decoding (packed Seagate counters, temperature min/max, lifetime writes in bytes, power-on units) | ✅ shown next to the raw value | ◐ | — | ✅ drivedb |
| NAS disks in the desktop app | ✅ add hosts in the fleet rail | — | — | — |
| Pre-OS (bootable) edition | ◐ UEFI app (`preos/dv-uefi`, read-only NVMe and SATA health), run under OVMF UEFI firmware in QEMU. Bootable Linux ISO (`preos/linux`) with the full `dvg`, including surface scan and repair of the disk that normally holds the OS, booted in QEMU. Neither has run on a physical machine yet | — | — | — |

## Footprint (measured on Windows 11, two NVMe drives)

| | Disk Vanguard |
|---|---|
| CLI binary | ~0.65 MB |
| GUI binary (fonts and icons embedded) | ~5.9 MB |
| `dvg watch` background monitor | ~4 MB working set, ~0.7 MB private |
| History per drive | fixed 192 KiB, never grows |

## Measured: volume benchmark

Samsung 970 EVO Plus, `dvg benchfs`, 256 MiB test file, 5 s per profile:

| Profile | Read MB/s | Write MB/s |
|---|---|---|
| SEQ1M Q8T1 | 2462 | 1626 |
| SEQ1M Q1T1 | 1847 | 1681 |
| RND4K Q32T1 | 839 | 1302 |
| RND4K Q1T1 | 39.8 | 89.0 |

## Where the others are still better

- **CrystalDiskInfo** has years of field testing across thousands of drive and bridge combinations. Disk Vanguard
  implements the same legacy bridge, CSMI and RST NVMe protocols, but they have only been checked against reference layouts, not
  real bridges or RST systems.
- **CrystalDiskMark** has a long track record, and its scores are the reference people quote. Disk Vanguard now
  covers its presets, custom profiles, mixed test and repeated runs, but its numbers have been compared on one machine
  only.
- **GSmartControl**, through smartmontools, runs on more operating systems. Disk Vanguard reads the same drive
  database natively when smartmontools is installed: per-model names, families, power-on units, firmware warnings and
  the common raw-value formats. Without it, hard disks get generic names and the built-in vendor decoders. A few rare
  formats are still shown as plain numbers: byte-order variants and special counters such as `loadunload`.
