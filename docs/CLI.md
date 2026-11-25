# `dvg` command reference

Drive numbers (`N`) are the indexes shown by `dvg list`: `\\.\PhysicalDriveN` on Windows, enumeration order on Linux.
RAID members start at 1000.

| Command | Does | Class |
|---|---|---|
| `dvg list` | One line per drive: model, size, bus, transport (`via`), temperature, health, status | read-only |
| `dvg info [N]` | Identity, health with every deduction, temperature state and limits, power-on time | read-only |
| `dvg smart [N]` | ATA attribute table (value, worst, threshold, raw, failing flags), NVMe health log, or SCSI log values | read-only |
| `dvg json` | Every drive as JSON, for scripts and monitoring systems | read-only |
| `dvg surface N [--quick]` | Unbuffered read scan. Prints the latency histogram, unreadable LBAs and the transfer-rate curve. `--quick` samples 1 % of the surface evenly | read-only |
| `dvg bench N` | SEQ1M Q1T1 and RND4K Q1T1 unbuffered reads: MB/s, IOPS, average latency | read-only |
| `dvg selftest N status` | Running test progress and the latest result (outcome, power-on hours, first failing LBA) | read-only |
| `dvg selftest N short\|extended\|abort --confirm SERIAL` | Starts or aborts the drive's built-in self-test. Without the matching serial, exits with code 3 and sends nothing | state-changing |
| `dvg watch [--interval S] [--once] [--exec CMD] [--webhook URL]` | Polls every drive and appends to history. Alerts on a health drop, a status change, new problem sectors or temperature over the limit | read-only |
| `dvg history N` | Recorded samples and the remaining-lifetime estimate | — |
| `dvg report [--format html\|json\|md] [--out FILE] [--redact]` | A full report. `--redact` replaces serials with a short non-reversible tag | read-only |
| `dvg service install [--interval S] [--webhook URL]` | Registers `dvg watch` at boot: a Windows scheduled task (SYSTEM), or the `disk-vanguard.service` systemd unit | — |
| `dvg service uninstall` | Removes exactly what `install` created | — |

## Alerts

- **`--exec CMD`** runs your command directly, not through a shell, with the alert in environment variables:
  `DVG_DRIVE_INDEX`, `DVG_MODEL`, `DVG_SERIAL` and `DVG_EVENTS`.
- **`--webhook URL`** posts JSON with `text` (Slack, Teams) and `content` (Discord) keys, plus structured `drive` and
  `events` fields. URLs that contain `ntfy` receive a plain-text body with a title.
- Delivery uses the operating system's `curl`, so Disk Vanguard carries no TLS stack of its own.

## Data location

History files (`*.dvh`) live in `$DVG_DATA`. If that is not set, they live in `%ProgramData%\DiskVanguard` on Windows
and in `$XDG_DATA_HOME/disk-vanguard` (or `~/.local/share/disk-vanguard`) on Linux.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Success |
| 1 | Error (device or I/O) |
| 2 | Usage error |
| 3 | Refused by the safety gate (missing or wrong confirmation), or `surface` found unreadable blocks |
