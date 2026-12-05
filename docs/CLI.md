# `dvg` command reference

Drive numbers (`N`) are the indexes shown by `dvg list`: `\\.\PhysicalDriveN` on Windows, enumeration order on Linux.
RAID members start at 1000, and remote (SSH) disks at 2000.

| Command | Does | Class |
|---|---|---|
| `dvg list` | One line per drive: model, size, bus, transport (`via`), temperature, health, status | read-only |
| `dvg info [N]` | Identity, health with every deduction, temperature state and limits, power-on time | read-only |
| `dvg smart [N]` | ATA attribute table (value, worst, threshold, raw, failing flags), NVMe health log, or SCSI log values | read-only |
| `dvg json` | Every drive as JSON, for scripts and monitoring systems | read-only |
| `dvg surface N [--quick]` | Unbuffered read scan. Prints the latency histogram, unreadable LBAs and the transfer-rate curve. `--quick` samples 1 % of the surface evenly | read-only |
| `dvg bench N` | SEQ1M Q1T1 and RND4K Q1T1 unbuffered reads: MB/s, IOPS, average latency | read-only |
| `dvg benchfs DIR [--preset standard\|peak\|real] [--profile LIST] [--mix PCT] [--runs N] [--size MIB] [--seconds S] [--read-only] [--json]` | Volume benchmark through the file system, unbuffered (`FILE_FLAG_NO_BUFFERING` / `O_DIRECT`). Works on any mounted volume, including SMB/NFS shares. Writes go only to its own temporary file, which is always deleted. Presets: **standard** (SEQ1M Q8T1, SEQ1M Q1T1, RND4K Q32T1, RND4K Q1T1), **peak** (SEQ1M Q8T1, SEQ128K Q32T1, RND4K Q32T16, RND4K Q1T1) and **real** (SEQ1M Q1T1, RND4K Q1T1). `--profile "SEQ1M Q8T1,RND4K Q32T16"` sets custom profiles (block 4K–64M, Q1–512, T1–64). `--mix 70` adds a mixed R70/W30 test. `--runs 3` keeps the best of three | writes a temp file |
| `dvg remote [USER@]HOST[:PORT] [--sudo] [--json]` | Lists every disk of a NAS or Linux server over SSH, read with the host's smartmontools (Synology, QNAP, TrueNAS, Unraid, OpenMediaVault…) | read-only |
| `dvg selftest N status` | Running test progress and the latest result (outcome, power-on hours, first failing LBA) | read-only |
| `dvg selftest N short\|extended\|abort --confirm SERIAL` | Starts or aborts the drive's built-in self-test. Without the matching serial, exits with code 3 and sends nothing | state-changing |
| `dvg repair N repair\|refresh\|overwrite [--pattern zero\|alt\|random\|lba --erase] [--range START_MIB:END_MIB] [--confirm SERIAL]` | **repair** rewrites only unreadable sectors (their data is already lost) so the drive recovers or reallocates them. **refresh** reads every sector, writes it back and verifies. **overwrite** writes a pattern and verifies, destroying the data, and needs `--erase`. Drives that report no serial confirm with `DRIVE<number>-<MiB>MB`. Refuses the system disk; locks and dismounts the target's volumes first. Lists repaired, unrepairable and mismatching LBAs | **destructive** |
| `dvg watch [--interval S] [--once] [--exec CMD] [--webhook URL] [--remote HOST]… [--sudo]` | Polls every drive and appends to history. Alerts on a health drop, a status change, new problem sectors or temperature over the limit. Each `--remote` adds a NAS or server, whose disks get history and alerts like local ones | read-only |
| `dvg history N` | Recorded samples and the remaining-lifetime estimate | — |
| `dvg report [--format html\|json\|md] [--out FILE] [--redact]` | A full report. `--redact` replaces serials with a short non-reversible tag | read-only |
| `dvg service install [--interval S] [--webhook URL]` | Registers `dvg watch` at boot and starts it now: a Windows scheduled task (SYSTEM), or the `disk-vanguard.service` systemd unit | — |
| `dvg service uninstall` | Removes exactly what `install` created | — |

## Alerts

- **`--exec CMD`** runs your command directly, not through a shell, with the alert in environment variables:
  `DVG_DRIVE_INDEX`, `DVG_MODEL`, `DVG_SERIAL` and `DVG_EVENTS`.
- **`--webhook URL`** posts JSON with `text` (Slack, Teams) and `content` (Discord) keys, plus structured `drive` and
  `events` fields. URLs that contain `ntfy` receive a plain-text body with a title.
- Delivery uses the operating system's `curl`, so Disk Vanguard carries no TLS stack of its own.

## NAS and remote servers

`dvg remote` and `watch --remote` run the system `ssh` client with `BatchMode=yes`, so they use your keys and
`~/.ssh/config` and never prompt or handle a password. On the remote side only `smartctl` runs, with read-only options
(`--scan-open`, `-i -H -A`, `-n standby` so sleeping disks stay asleep). Device names reported by the host are
validated against a strict character set before they are passed back, because ssh hands the command to a remote shell.
Use `--sudo` when the host allows only root to run smartctl; it runs `sudo -n`, which fails rather than prompting.

## Data location

History files (`*.dvh`) live in `$DVG_DATA`. If that is not set, they live in `%ProgramData%\DiskVanguard` on Windows.
On Linux, root (the monitor service, and the desktop app, which always runs as root) uses `/var/lib/disk-vanguard`;
other users use `$XDG_DATA_HOME/disk-vanguard` (or `~/.local/share/disk-vanguard`). Files written by root are readable
by every user.

`dvg watch` also rewrites `status.json` there after every cycle: the time, the interval, and per drive the health,
status, temperature, problem count and that cycle's alerts. The tray agent reads it.

## Tray agent

`diskvanguard-tray` runs as the signed-in user and only reads `status.json`; it never opens a drive. The icon is
green, amber or red for the worst drive and shows the hottest drive's temperature; it is grey when the status is
missing or older than three intervals plus a minute, which means the monitor is not running. Its menu opens the
desktop app, lists the drives, sets up the monitor when needed (`dvg service install` through the UAC prompt or
`pkexec`), and turns **Start at login** on or off (the per-user `Run` value "Disk Vanguard Tray" on Windows,
`~/.config/autostart/diskvanguard-tray.desktop` on Linux). New alerts in a snapshot appear once as a desktop
notification.

| Option | What it does |
|---|---|
| `--autostart` | Used by the sign-in entries. Exits at once if the user turned **Start at login** off while the installer's all-users entry remains |
| `--self-test` | Prints what the tray would show (state, tooltip, menu) and the icon as text, then exits. Changes nothing |
| `--version` | Prints the version |

## Drive database

When smartmontools is installed, Disk Vanguard reads its drive database (`drivedb.h`, plus your own
`smart_drivedb.h` or `drivedb-add.h` additions) during detection. It does not run smartctl for this. For each ATA
drive it finds in the database, it uses:

- the model family, shown by `dvg info`;
- the model's own attribute names;
- the unit of the power-on counter;
- any firmware warnings, which are added to the drive's notes.

The database is read from the standard install locations. Set `DVG_DRIVEDB` to the path of one file to use that file
instead. Nothing is kept in memory after detection.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Success |
| 1 | Error (device or I/O) |
| 2 | Usage error |
| 3 | Refused by the safety gate (missing or wrong confirmation), or `surface` found unreadable blocks |
| 5 | `repair` finished, but some sectors stayed unreadable or failed verification |
