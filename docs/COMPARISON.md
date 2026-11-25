# Comparison

Disk Vanguard aims to replace a combined CrystalDiskInfo + CrystalDiskMark + GSmartControl setup with one tool. This
page shows where it already does that, and where those mature tools are still ahead.

✅ supported · ◐ partial · — not available

| Capability | Disk Vanguard | CrystalDiskInfo | CrystalDiskMark | GSmartControl |
|---|---|---|---|---|
| Windows | ✅ | ✅ | ✅ | ✅ |
| Linux | ◐ backend built, hardware run pending | — | — | ✅ |
| macOS / BSD | — | — | — | ✅ |
| ATA / SATA S.M.A.R.T. | ✅ native | ✅ native | — | ✅ via smartctl |
| NVMe health log | ✅ native | ✅ native | — | ✅ via smartctl |
| SAS / SCSI log pages | ✅ native | ◐ | — | ✅ via smartctl |
| USB SATA (SAT) | ✅ | ✅ | — | ✅ |
| USB NVMe bridges | ◐ JMicron, ASMedia, Realtek | ✅ more bridge families | — | ✅ via smartctl |
| Legacy USB-ATA bridges (Cypress, Sunplus, JMicron 20329…) | — planned | ✅ | — | ✅ |
| Hardware RAID members | ◐ via StorCLI/PERCCLI/SSACLI if installed | ◐ MegaRAID, CSMI, Intel RST | — | ◐ via smartctl device types |
| Explainable health score (each deduction shown) | ✅ | — Good/Caution/Bad | — | — |
| Temperature limits from the drive (WCTEMP/CCTEMP) | ✅ | ◐ | — | — |
| Self-tests (short / extended / abort, results log) | ✅ behind serial confirmation | — | — | ✅ |
| Surface scan (latency map, unreadable LBAs) | ✅ read-only | — | — | — |
| Sequential and random read benchmark | ✅ Q1T1 | — | ✅ | — |
| Write benchmark, multi-queue / multi-thread | — planned | — | ✅ | — |
| History and lifetime estimate | ✅ ring file, trend fit | ◐ graphs | — | — |
| Alerts | ✅ webhook (Slack/Discord/Teams/ntfy) and custom command | ✅ mail, sound, event log | — | — |
| Boot-time background monitor | ✅ scheduled task / systemd | ✅ resident tray | — | — |
| Reports | ✅ HTML / JSON / Markdown, serial redaction | ◐ text copy | ◐ text copy | ◐ text output |
| Scriptable CLI with JSON | ✅ `dvg` | — | — | ◐ smartctl itself |
| Default-deny command safety gate | ✅ | — | — | — |
| Memory-safe implementation | ✅ Rust, `unsafe` only in FFI crates | — C++ | — C++ | — C++ |
| Drive-specific attribute database | ◐ generic names | ✅ | — | ✅ smartmontools drivedb |
| Pre-OS (bootable) edition | coming soon | — | — | — |

## Footprint (measured on Windows 11, two NVMe drives)

| | Disk Vanguard |
|---|---|
| CLI binary | ~0.5 MB |
| GUI binary (fonts and icons embedded) | ~5.9 MB |
| `dvg watch` background monitor | ~4 MB working set, ~0.7 MB private |
| History per drive | fixed 192 KiB, never grows |

## Where the others are still better

- **CrystalDiskInfo** has years of field testing across thousands of drive and bridge combinations. It supports more
  USB bridges, Intel RST and CSMI natively, and has a large per-vendor attribute table.
- **CrystalDiskMark** is the reference for benchmarks: write tests, multiple queue depths and thread counts, and
  profiles. Disk Vanguard measures reads at Q1T1 only.
- **GSmartControl**, through smartmontools, runs on more operating systems and uses the drivedb for model-specific
  attribute interpretation. Disk Vanguard can use smartmontools as its optional extended compatibility backend.
