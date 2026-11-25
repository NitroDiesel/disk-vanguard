# Comparison

Disk Vanguard aims to replace a combined CrystalDiskInfo + CrystalDiskMark + GSmartControl setup with one tool. This
page shows where it already does that, and where those mature tools are still ahead.

✅ supported · ◐ partial · — not available

| Capability | Disk Vanguard | CrystalDiskInfo | CrystalDiskMark | GSmartControl |
|---|---|---|---|---|
| Windows | ✅ | ✅ | ✅ | ✅ |
| Linux | ◐ backend built and type-checked, hardware run pending | — | — | ✅ |
| macOS / BSD | — | — | — | ✅ |
| ATA / SATA S.M.A.R.T. | ✅ native | ✅ native | — | ✅ via smartctl |
| NVMe health log | ✅ native | ✅ native | — | ✅ via smartctl |
| SAS / SCSI log pages | ✅ native | ◐ | — | ✅ via smartctl |
| USB SATA (SAT) | ✅ | ✅ | — | ✅ |
| USB NVMe bridges | ✅ JMicron, ASMedia, Realtek | ✅ | — | ✅ via smartctl |
| Legacy USB-ATA bridges (JMicron 203xx, Cypress, Sunplus, I-O DATA, Logitec, Prolific) | ◐ implemented to reference layouts, not yet run on real bridges | ✅ | — | ◐ some, via smartctl |
| Hardware RAID members | ◐ via StorCLI/PERCCLI/SSACLI if installed | ◐ MegaRAID, CSMI, Intel RST | — | ◐ via smartctl device types |
| NAS disks (Synology, QNAP, TrueNAS, Unraid, OMV) | ✅ over SSH, read-only, with history and alerts | — | — | — |
| Explainable health score (each deduction shown) | ✅ | — Good/Caution/Bad | — | — |
| Temperature limits from the drive (WCTEMP/CCTEMP) | ✅ | ◐ | — | — |
| Self-tests (short / extended / abort, results log) | ✅ behind serial confirmation | — | — | ✅ |
| Surface scan (latency map, unreadable LBAs) | ✅ read-only | — | — | — |
| Raw-device read benchmark | ✅ SEQ1M / RND4K Q1T1 | — | — | — |
| Volume benchmark, reads and writes, Q1–Q32 | ✅ SEQ1M Q8T1/Q1T1, RND4K Q32T1/Q1T1 | — | ✅ more profiles and presets | — |
| Benchmark a network share | ✅ | — | ✅ | — |
| History and lifetime estimate | ✅ ring file, trend fit | ◐ graphs | — | — |
| Alerts | ✅ webhook (Slack/Discord/Teams/ntfy) and custom command | ✅ mail, sound, event log | — | — |
| Boot-time background monitor | ✅ scheduled task / systemd | ✅ resident tray | — | — |
| Reports | ✅ HTML / JSON / Markdown, serial redaction | ◐ text copy | ◐ text copy | ◐ text output |
| Scriptable CLI with JSON | ✅ `dvg` | — | — | ◐ smartctl itself |
| Default-deny command safety gate | ✅ | — | — | — |
| Memory-safe implementation | ✅ Rust, `unsafe` only in FFI crates | — C++ | — C++ | — C++ |
| Vendor attribute names | ◐ 29 SSD vendor families; generic names for HDDs | ✅ | — | ✅ smartmontools drivedb, per model |
| Pre-OS (bootable) edition | coming soon | — | — | — |

## Footprint (measured on Windows 11, two NVMe drives)

| | Disk Vanguard |
|---|---|
| CLI binary | ~0.55 MB |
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
  implements the same legacy bridge protocols, but they have only been checked against reference layouts, not real
  bridges. CrystalDiskInfo also supports Intel RST and CSMI natively.
- **CrystalDiskMark** offers more profiles, a mixed read/write test, real-world presets and adjustable queue and
  thread counts. Disk Vanguard runs its four standard profiles.
- **GSmartControl**, through smartmontools, runs on more operating systems and interprets attributes per drive model
  from the drivedb, including hard disks. Disk Vanguard can use smartmontools as its optional extended compatibility
  backend.
