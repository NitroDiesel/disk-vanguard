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
| `dvg benchfs DIR [--preset standard\|peak\|real] [--profile LIST] [--mix PCT] [--runs N] [--size MIB] [--seconds S] [--read-only] [--json]` | Volume benchmark through the file system, unbuffered (`FILE_FLAG_NO_BUFFERING` / `O_DIRECT`). Requires direct I/O support on the selected volume or share. Writes are confined to a new temporary file. Presets: **standard** (SEQ1M Q8T1, SEQ1M Q1T1, RND4K Q32T1, RND4K Q1T1), **peak** (SEQ1M Q8T1, SEQ128K Q32T1, RND4K Q32T16, RND4K Q1T1) and **real** (SEQ1M Q1T1, RND4K Q1T1). `--profile "SEQ1M Q8T1,RND4K Q32T16"` sets custom profiles (block 4K–64M, Q1–512, T1–64). `--mix 70` adds a mixed R70/W30 test. `--runs 3` keeps the best of three | writes a temp file |
| `dvg remote [USER@]HOST[:PORT] [--sudo] [--json]` | Lists every disk of a NAS or Linux server over SSH, read with the host's smartmontools (Synology, QNAP, TrueNAS, Unraid, OpenMediaVault…) | read-only |
| `dvg selftest N status` | Running test progress and the latest result (outcome, power-on hours, first failing LBA) | read-only |
| `dvg selftest N short\|extended\|abort --confirm SERIAL` | Starts or aborts the drive's built-in self-test. Without the matching serial, exits with code 3 and sends nothing | state-changing |
| `dvg repair N repair\|refresh\|overwrite [--pattern zero\|alt\|random\|lba --erase] [--range START_MIB:END_MIB] [--confirm SERIAL]` | **repair** may destroy recoverable data on persistently unreadable sectors. **refresh** rewrites and verifies readable data. **overwrite** destroys the selected range and needs `--erase`. Drives without a serial use `DRIVE<number>-<MiB>MB`. See [writer safeguards](SAFETY.md) | **destructive** |
| `dvg watch [--interval S] [--once] [--sleeping-disks leave\|read] [--exec CMD] [--webhook URL] [--remote HOST]… [--sudo]` | Polls every drive and appends to history. Alerts on a health drop, a status change, new problem sectors or temperature over the limit. Each `--remote` adds a NAS or server, whose disks get history and alerts like local ones. If a remote host or disk cannot be read, `--once` exits with 1 after saving the available results. Hard disks that are asleep are left alone ([details](#sleeping-hard-disks)) | read-only |
| `dvg history N` | Recorded samples and the remaining-lifetime estimate | — |
| `dvg report [--format html\|json\|md] [--out FILE] [--redact]` | A full report. `--redact` replaces serials with a short non-reversible tag | read-only |
| `dvg service install [--interval S] [--sleeping-disks leave\|read] [--webhook-stdin\|--webhook URL\|--no-webhook]` | Registers and starts the boot monitor as a Windows SYSTEM task or Linux systemd unit. Default interval 600 seconds, minimum 10. Omitting webhook options preserves a protected destination. `--sleeping-disks` saves the [setting](#sleeping-hard-disks); omitting it keeps the current one | — |
| `dvg service uninstall` | Removes exactly what `install` created | — |

## Changes in v0.6.0

- `--help`, `-h` and `help` print the usage of every command instead of running it. A missing or malformed number,
  such as `--interval abc` or a bad `benchfs` `--size`, `--runs` or `--seconds`, is refused with exit code 2 instead of
  being replaced by the default.
- `watch` and `service install` take `--sleeping-disks leave|read`. By default, hard disks that are asleep are left
  alone ([details](#sleeping-hard-disks)).
- `watch` sends undelivered webhook alerts again at every check ([details](#alerts)).
- `service install` warns when ordinary users could replace the program it registers, then installs as before.
- `surface` stops when the drive is gone, and exits with 1 instead of counting every following block as unreadable.
- `repair` works while a CD/DVD drive, a mounted ISO image or an empty card reader is present. Refresh writes failed
  or mismatching data again and gives up on a failing disk only between blocks ([details](SAFETY.md)).

## Changes in v0.5.0

- For raw writes, `--range 1:3` selects bytes from 1 MiB up to but excluding 3 MiB. Omitting the option selects
  the whole disk. Missing, duplicate, invalid and overflowing ranges are refused. The range must fit the disk.
  Back up first. Refresh skips persistent media errors and ambiguous I/O errors stop the operation.
- `benchfs` rejects profiles that exceed the test file or a 512 MiB queue buffer budget. Even `--read-only`
  prepares a temporary file before measuring reads.
- `watch --once` exits with an error if history or snapshot persistence fails. Delivery errors are logged separately.
- Continuous monitoring reports a missing drive once after two consecutive misses, including remote outages.
  The warning identifies the last known disk number and omits stale health and temperature readings. This state
  lasts only for the life of the monitor process.
- Linux shows the namespace device path for native NVMe. Namespace 1 keeps the existing history name.
  Additional namespaces have separate history and alert keys. The CLI refuses raw writes and controller-wide
  self-test changes if multiple namespaces share a controller or the namespace ID is unknown.

## Alerts

- **`--exec CMD`** runs your command directly, not through a shell, with the alert in environment variables:
  `DVG_DRIVE_INDEX`, `DVG_MODEL`, `DVG_SERIAL` and `DVG_EVENTS`.
- **`--webhook URL`** posts JSON with `text` (Slack, Teams) and `content` (Discord) keys, plus structured `drive` and
  `events` fields. URLs that contain `ntfy` receive a plain-text body with a title.
- Delivery uses the operating system's `curl`, so Disk Vanguard carries no TLS stack of its own.
- When a webhook cannot be reached, for example at boot before the network is up, `dvg watch` keeps the alert and
  tries again at every check. The late message says when the change was found. An alert is dropped after five
  attempts in which the request was sent, or when 50 newer ones are waiting. A timeout while connecting or a failed
  TLS handshake does not count. Waiting alerts are lost if the monitor restarts. With `--once`, an undelivered webhook makes the command exit with an error.
- Commands run with the caller's privileges and have a 30-second timeout. Commands and JSON webhooks can
  receive real serial numbers. Use a trusted command or HTTPS destination.
- Prefer piping a single URL from a secret manager to `dvg service install --webhook-stdin` from an elevated
  shell. A literal `--webhook URL` can appear in shell history or process listings. New tasks and units contain
  only a flag. The Linux service reads `/etc/disk-vanguard-webhook` (root, mode `0600`). The Windows task reads
  an encrypted value under `HKLM\SOFTWARE\DiskVanguard\Monitor` restricted to SYSTEM and Administrators.
  Windows service setup uses the built-in Windows PowerShell and Task Scheduler.
- Install the service from a folder only administrators can change. `dvg service install` warns when users could
  replace the program it is about to run as SYSTEM or root ([why](SAFETY.md#5-external-programs)).
- Reinstalling keeps the protected URL. Use `dvg service install --no-webhook` to disable it. If a legacy task
  or unit contains the URL itself, replace it explicitly or disable it before reinstalling. Rotate exposed URLs.
- GUI webhooks are separate. Enter the URL and click **Activate webhook** each session. Editing the URL
  disarms it. A delivery batch already in progress can finish. Older saved URLs are ignored and can be
  removed on the Alerts page. Configure a destination in only one place to avoid duplicate alerts.

## Sleeping hard disks

Before each check, the monitor finds out whether a hard disk is asleep, in ways that do not wake it: it asks the
operating system whether it has powered the disk down, and if not, asks the disk with CHECK POWER MODE, directly or
through the USB bridge. A disk that is asleep is not read until something else has woken it. It stays in the status
file and the tray with its last-known values, marked as asleep. It gets no history sample and does not count as
missing. If it is unplugged, the missing-drive warning still comes.

This is on by default, also for monitors that were installed by a version without the setting. To read every disk at
every check, which can spin it up:

- turn off **Leave sleeping hard disks asleep** on the desktop app's Alerts page, or
- run `dvg service install --sleeping-disks read` (`leave` turns it back on), or
- pass `--sleeping-disks read` to `dvg watch`, for that run only.

The first two write `monitor.txt` in the [data folder](#data-location). The monitor reads it before every check, so a
change needs no restart.

Always read, whatever the setting: SSDs, NVMe drives, disks and USB bridges that do not report a power mode (such as
SAS disks and older USB bridges), and members of a hardware RAID that a vendor tool reports. Disks read over SSH or
through the extended compatibility backend are never woken, whatever the setting. The setting is about the monitor
only: the desktop app and the other `dvg` commands read every disk.

## NAS and remote servers

`dvg remote` and `watch --remote` run the system `ssh` client with `BatchMode=yes`, so they use your keys and
`~/.ssh/config` and never prompt or handle a password. On the remote side only `smartctl` runs, with read-only options
(`--scan-open`, `-i -H -A`, `-n standby` so sleeping disks stay asleep). Device names reported by the host are
validated against a strict character set before they are passed back, because ssh hands the command to a remote shell.
Use `--sudo` when the host allows only root to run smartctl; it runs `sudo -n`, which fails rather than prompting.

## Data location

History files (`*.dvh`) live in `$DVG_DATA`. If that is not set, they live in `%ProgramData%\DiskVanguard` on Windows.
On Linux, root (the monitor service, and the desktop app, which always runs as root) uses `/var/lib/disk-vanguard`;
other users use `$XDG_DATA_HOME/disk-vanguard` (or `~/.local/share/disk-vanguard`). After v0.4.0, new Unix history
and adjustment files are created with mode `0600`. The Linux monitor directory uses mode `0711` so the tray can
open the shared snapshot without listing history filenames. Existing Unix file permissions are unchanged.
Windows service setup restricts the default data folder to SYSTEM and Administrators with traversal for users.
The shared snapshot is readable by users. History filenames can contain serials.

`dvg watch` also rewrites `status.json` there after every cycle: the time, the interval, and per drive the health,
status, temperature, problem count, that cycle's alerts and whether it is asleep (`asleep`; the other values are then from
the last check that found it awake). The tray agent reads this shared file. The v1
`serial` field now holds an opaque comparison key. Snapshots from older monitors can contain real serials.

## Tray agent

`diskvanguard-tray` runs as the signed-in user and only reads `status.json`; it never opens a drive. The icon is
green, amber or red for the worst drive and shows the hottest drive's temperature; a sleeping hard disk counts
with its health, not with its last temperature, and is marked "asleep"; it is grey when the status is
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
