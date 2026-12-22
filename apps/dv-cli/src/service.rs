//! Installs `dvg watch` as an always-on background monitor: a Windows scheduled task that starts at boot as
//! SYSTEM, or a systemd service on Linux. Uninstall removes exactly what install created.

#[cfg(not(windows))]
pub const UNIT_PATH: &str = "/etc/systemd/system/disk-vanguard.service";
#[cfg(not(windows))]
pub const WEBHOOK_PATH: &str = "/etc/disk-vanguard-webhook";

use std::path::{Path, PathBuf};

use dv_report::monitor::SleepingDisks;

pub fn stdin_webhook(input: impl std::io::Read) -> Result<String, &'static str> {
    use std::io::BufRead;
    let mut value = String::new();
    std::io::BufReader::new(input.take(8195)).read_line(&mut value).map_err(|_| "cannot read webhook")?;
    let url = value.trim_end_matches(['\r', '\n']);
    if url.len() > 8192 || !dv_report::notify::valid_webhook(url) {
        return Err("expected a valid webhook on standard input");
    }
    Ok(url.to_owned())
}

#[derive(PartialEq, Eq)]
pub enum Webhook {
    Keep,
    Replace(String),
    Clear,
}

pub const SLEEPING_DISKS_VALUES: &str = "--sleeping-disks takes \"leave\" (do not wake them) or \"read\"";

pub struct Options {
    pub interval: u64,
    pub webhook: Webhook,
    /// `None` keeps the current setting.
    pub sleeping_disks: Option<SleepingDisks>,
}

/// Validate every option before replacing an existing service or its credentials.
pub fn options(args: &[String], input: impl std::io::Read) -> Result<Options, &'static str> {
    let mut interval = None;
    let mut hook = Webhook::Keep;
    let mut stdin = false;
    let mut sleeping_disks = None;
    let mut options = args.iter().map(String::as_str);
    while let Some(arg) = options.next() {
        match arg {
            "--interval" if interval.is_none() => {
                let s = options.next().ok_or("missing interval")?;
                interval = Some(s.parse::<u64>().ok().filter(|v| *v >= 10).ok_or("interval must be at least 10 seconds")?);
            }
            "--sleeping-disks" if sleeping_disks.is_none() => {
                sleeping_disks = Some(options.next().and_then(SleepingDisks::parse).ok_or(SLEEPING_DISKS_VALUES)?);
            }
            "--webhook" if hook == Webhook::Keep && !stdin => {
                let s = options.next().filter(|s| s.len() <= 8192 && dv_report::notify::valid_webhook(s))
                    .ok_or("invalid or missing webhook URL")?;
                hook = Webhook::Replace(s.to_owned());
            }
            "--webhook-stdin" if hook == Webhook::Keep && !stdin => stdin = true,
            "--no-webhook" if hook == Webhook::Keep && !stdin => hook = Webhook::Clear,
            _ => return Err("unknown or duplicate service option"),
        }
    }
    if stdin {
        hook = Webhook::Replace(stdin_webhook(input)?);
    }
    Ok(Options { interval: interval.unwrap_or(600), webhook: hook, sleeping_disks })
}

/// The systemd unit is public. Keep the optional credential in a separate root-only file.
#[cfg(unix)]
pub fn set_webhook(url: Option<&str>) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let Some(url) = url else {
        return match std::fs::remove_file(WEBHOOK_PATH) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        };
    };
    let tmp = format!("{WEBHOOK_PATH}.{}.tmp", std::process::id());
    let mut file = std::fs::OpenOptions::new().mode(0o600).create_new(true).write(true).open(&tmp)?;
    let res = file.write_all(url.as_bytes()).and_then(|_| file.sync_all()).and_then(|_| std::fs::rename(&tmp, WEBHOOK_PATH));
    if res.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    res
}

/// A secret never belongs in either the task command line or the public unit.
pub fn watch_args(interval: u64, has_webhook: bool) -> Vec<String> {
    let mut args = vec!["watch".into(), "--interval".into(), interval.to_string()];
    if has_webhook {
        args.push("--service-webhook".into());
    }
    args
}

/// The parts of `exe`'s path that a user without administrator rights could change.
#[cfg(windows)]
fn changeable_by_users(exe: &Path) -> std::io::Result<Vec<PathBuf>> {
    dv_win::trust::changeable_by_users(exe)
}

/// The parts of `exe`'s path that a user other than root could change. The running program's path has no links left.
#[cfg(unix)]
fn changeable_by_users(exe: &Path) -> std::io::Result<Vec<PathBuf>> {
    use std::os::unix::fs::MetadataExt;
    let mut out = Vec::new();
    for path in exe.ancestors() {
        let m = std::fs::metadata(path)?;
        if unix_changeable(m.uid(), m.gid(), m.mode(), m.is_dir()) {
            out.push(path.to_path_buf());
        }
    }
    Ok(out)
}

/// Owned by another user, or writable by a group or everyone. In a folder with the sticky bit, such as `/tmp`, others
/// can add files but not replace existing ones.
#[cfg(any(unix, test))]
fn unix_changeable(uid: u32, gid: u32, mode: u32, folder: bool) -> bool {
    let writable = mode & 0o002 != 0 || (mode & 0o020 != 0 && gid != 0);
    uid != 0 || (writable && !(folder && mode & 0o1000 != 0))
}

/// A warning to show before `exe` becomes a service, when users could swap it for a program of their own.
pub fn path_warning(exe: &Path) -> Option<String> {
    match changeable_by_users(exe) {
        Ok(paths) => warning_text(&paths),
        Err(e) => Some(format!("Warning: cannot check who may change {}: {e}", exe.display())),
    }
}

fn warning_text(paths: &[PathBuf]) -> Option<String> {
    if paths.is_empty() {
        return None;
    }
    let (account, admin, fix) = if cfg!(windows) {
        ("SYSTEM", "an administrator", "use the Disk Vanguard installer, or move the folder to Program Files")
    } else {
        ("root", "root", "use the Disk Vanguard package, or move the folder to /opt, owned by root and writable only by root")
    };
    let list: String = paths.iter().map(|p| format!("  {}\n", p.display())).collect();
    Some(format!(
        "Warning: users who are not {admin} can change:\n{list}The monitor starts from there as {account} at every boot. Anyone who can change it could replace dvg with a\nprogram of their own and take over this computer. To fix this, {fix}.\nThen run \"dvg service install\" again from the new place."
    ))
}

#[cfg(windows)]
pub fn windows(operation: &str, exe: &str, args: &[String], hook: &Webhook) -> std::io::Result<Vec<u8>> {
    use std::io::{self, Write};
    use std::process::{Command, Stdio};
    let system = dv_win::system_directory()?;
    let mut child = Command::new(system.join(r"WindowsPowerShell\v1.0\powershell.exe"))
        .current_dir(&system)
        .args(["-NoLogo", "-NonInteractive", "-NoProfile", "-Command", include_str!("monitor.ps1")])
        .env("DVG_MONITOR_OPERATION", operation)
        .env("DVG_MONITOR_EXE", exe)
        .env("DVG_MONITOR_ARGS", args.join(" "))
        .env("DVG_MONITOR_KEEP", if *hook == Webhook::Keep { "1" } else { "0" })
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn()?;
    let bytes = match hook { Webhook::Replace(s) => s.as_bytes(), _ => &[] };
    let sent = child.stdin.take().ok_or_else(|| io::Error::other("missing monitor pipe"))?.write_all(bytes);
    let out = child.wait_with_output()?;
    sent?;
    if !out.status.success() {
        return Err(io::Error::other("Windows monitor operation failed (requires Administrator rights)"));
    }
    Ok(out.stdout)
}

#[cfg(windows)]
pub fn read_webhook() -> std::io::Result<String> {
    String::from_utf8(windows("read", "", &[], &Webhook::Keep)?).map_err(std::io::Error::other)
}

#[cfg(not(windows))]
pub fn read_webhook() -> std::io::Result<String> {
    use std::os::unix::fs::MetadataExt;
    use std::io::Read;
    let file = std::fs::File::open(WEBHOOK_PATH)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.uid() != 0 || meta.mode() & 0o077 != 0 {
        return Err(std::io::Error::other("expected a root-only webhook file"));
    }
    let mut url = String::new();
    file.take(8193).read_to_string(&mut url)?;
    Ok(url)
}

#[cfg(any(not(windows), test))]
/// systemd unit text.
pub fn systemd_unit(exe: &str, args: &[String]) -> String {
    let exe = format!("\"{}\"", exe.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%").replace('$', "$$"));
    format!(
        "[Unit]\nDescription=Disk Vanguard storage monitor\nAfter=local-fs.target\n\n[Service]\nType=simple\nExecStart={exe} {}\nRestart=on-failure\nNice=10\nIOSchedulingClass=idle\nProtectHome=yes\nNoNewPrivileges=yes\nStateDirectory=disk-vanguard\nStateDirectoryMode=0711\n\n[Install]\nWantedBy=multi-user.target\n",
        args.join(" ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_input_is_bounded_and_never_becomes_a_service_argument() {
        let parse = |s: &str| options(&s.split_whitespace().map(str::to_owned).collect::<Vec<_>>(), &b"https://example.invalid/test\r\n"[..]);
        let o = parse("--webhook-stdin --interval 10").unwrap();
        assert!(o.interval == 10 && o.webhook == Webhook::Replace("https://example.invalid/test".to_owned()) && o.sleeping_disks.is_none());
        assert_eq!(parse("--sleeping-disks read").unwrap().sleeping_disks, Some(SleepingDisks::Read));
        assert_eq!(parse("--sleeping-disks leave --interval 60").unwrap().sleeping_disks, Some(SleepingDisks::Leave));
        assert!(parse("").unwrap().webhook == Webhook::Keep);
        assert!(parse("--no-webhook").unwrap().webhook == Webhook::Clear);
        for bad in ["--webhook", "--webhook-stdin --webhook https://example.invalid", "--interval wrong", "--interval 9", "--webhok", "--no-webhook --webhook-stdin", "--sleeping-disks", "--sleeping-disks wake", "--sleeping-disks read --sleeping-disks read"] {
            assert!(parse(bad).is_err());
        }
        assert!(stdin_webhook(format!("https://example.invalid/{}", "x".repeat(8192)).as_bytes()).is_err());
        assert!(stdin_webhook(&b"\n"[..]).is_err());
    }

    #[test]
    fn unix_paths_only_root_can_change() {
        for (uid, gid, mode, folder, expected) in [
            (0, 0, 0o755, false, false),
            (0, 0, 0o775, true, false),
            (0, 20, 0o755, true, false),
            (0, 20, 0o775, true, true),
            (0, 0, 0o777, false, true),
            (0, 0, 0o1777, true, false),
            (0, 0, 0o1777, false, true),
            (1000, 1000, 0o700, true, true),
        ] {
            assert_eq!(unix_changeable(uid, gid, mode, folder), expected, "{uid}:{gid} {mode:o}");
        }
    }

    #[test]
    fn the_warning_names_the_path_the_risk_and_the_fix() {
        assert_eq!(warning_text(&[]), None);
        let t = warning_text(&["portable/dvg".into(), "portable".into()]).unwrap();
        assert!(t.contains("  portable/dvg\n  portable\n") && t.contains("at every boot") && t.contains("To fix this"), "{t}");
        assert!(path_warning(Path::new("no-such-folder/dvg")).unwrap().contains("cannot check"));
    }

    #[test]
    fn task_and_unit_contents() {
        let a = watch_args(300, true);
        assert_eq!(a, ["watch", "--interval", "300", "--service-webhook"]);
        assert_eq!(watch_args(300, false), ["watch", "--interval", "300"]);
        let u = systemd_unit("/opt/Disk Vanguard/dvg", &a);
        assert!(u.contains("ExecStart=\"/opt/Disk Vanguard/dvg\" watch --interval 300 --service-webhook"));
        assert!(!u.contains("https://"));
        assert!(u.contains("NoNewPrivileges=yes"));
        assert!(u.contains("StateDirectory=disk-vanguard\nStateDirectoryMode=0711\n"));
    }
}
