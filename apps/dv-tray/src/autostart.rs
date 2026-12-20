//! "Start at login" for the current user. Windows: the `Run` value "Disk Vanguard Tray" under HKCU. Linux:
//! `~/.config/autostart/diskvanguard-tray.desktop`. Both start the tray with `--autostart`.
//!
//! On Windows the installer can also add the value for every user (HKLM). A user cannot remove that one, so turning
//! the option off then leaves a per-user marker file, and a copy started with `--autostart` exits at once.

use std::io;
use std::path::PathBuf;

pub const NAME: &str = "Disk Vanguard Tray";

fn exe() -> PathBuf {
    std::env::current_exe().map_or_else(|_| PathBuf::from("diskvanguard-tray"), |p| if cfg!(target_os = "linux") { installed(p) } else { p })
}

/// Linux adds " (deleted)" to the path of a running program whose file was replaced, as a package upgrade does. The new
/// version is at the path without it.
#[cfg_attr(windows, allow(dead_code))]
fn installed(exe: PathBuf) -> PathBuf {
    match exe.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        Some(p) if !exe.exists() => p.into(),
        _ => exe,
    }
}

#[cfg(windows)]
fn opt_out_marker() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("DiskVanguard").join("tray-autostart-off"))
}

/// Whether the tray starts at sign-in for this user.
#[cfg(windows)]
pub fn enabled() -> bool {
    let mine = dv_win::tray::run_value(false, NAME).is_some();
    let everyone = dv_win::tray::run_value(true, NAME).is_some();
    mine || (everyone && !opted_out())
}

/// `true` when this user turned off the all-users start (see the module notes).
#[cfg(windows)]
pub fn opted_out() -> bool {
    opt_out_marker().is_some_and(|p| p.exists())
}

#[cfg(windows)]
pub fn set(on: bool) -> io::Result<()> {
    let marker = opt_out_marker();
    if on {
        dv_win::tray::set_run_value(NAME, Some(&format!("\"{}\" --autostart", exe().display())))?;
        if let Some(m) = marker {
            let _ = std::fs::remove_file(m);
        }
        return Ok(());
    }
    dv_win::tray::set_run_value(NAME, None)?;
    if dv_win::tray::run_value(true, NAME).is_some()
        && let Some(m) = marker
    {
        if let Some(parent) = m.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(m, b"")?;
    }
    Ok(())
}

#[cfg(not(windows))]
fn desktop_file() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        // The specification says to ignore a relative path; that covers an empty one.
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("autostart").join("diskvanguard-tray.desktop"))
}

/// The autostart entry for `exe` (freedesktop Desktop Entry). In a quoted argument, `"`, `` ` ``, `$` and `\` are escaped
/// with a backslash. That backslash is doubled, because the file format reads escapes of its own first. `%` starts a
/// field code unless it is doubled.
#[cfg_attr(windows, allow(dead_code))]
pub fn desktop_entry(exe: &std::path::Path) -> String {
    let mut quoted = String::new();
    for c in exe.display().to_string().chars() {
        match c {
            '"' | '`' | '$' => quoted.extend(["\\\\", c.encode_utf8(&mut [0; 4])]),
            '\\' => quoted.push_str("\\\\\\\\"),
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    format!(
        "[Desktop Entry]\nType=Application\nName={NAME}\nComment=Drive status in the notification area\nExec=\"{quoted}\" --autostart\nIcon=diskvanguard\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
    )
}

/// Whether an autostart entry starts its program. Desktop settings turn one off with either of these keys instead of
/// deleting it.
#[cfg_attr(windows, allow(dead_code))]
fn entry_on(text: &str) -> bool {
    !text.lines().filter_map(|l| l.split_once('=')).any(|(k, v)| matches!((k.trim(), v.trim()), ("Hidden", "true") | ("X-GNOME-Autostart-enabled", "false")))
}

#[cfg(not(windows))]
pub fn enabled() -> bool {
    desktop_file().and_then(|p| std::fs::read_to_string(p).ok()).is_some_and(|t| entry_on(&t))
}

#[cfg(not(windows))]
pub fn opted_out() -> bool {
    false
}

#[cfg(not(windows))]
pub fn set(on: bool) -> io::Result<()> {
    let path = desktop_file().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no home directory"))?;
    if on {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, desktop_entry(&exe()))
    } else {
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn desktop_entry_quotes_the_path() {
        let e = super::desktop_entry(std::path::Path::new("/opt/my apps/diskvanguard-tray"));
        assert!(e.contains("Exec=\"/opt/my apps/diskvanguard-tray\" --autostart\n"), "{e}");
        assert!(e.starts_with("[Desktop Entry]\nType=Application\n"));
    }

    #[test]
    fn desktop_entry_escapes_special_characters() {
        let e = super::desktop_entry(std::path::Path::new(r#"/opt/50%/a$b`c"d\e"#));
        assert!(e.contains(r#"Exec="/opt/50%%/a\\$b\\`c\\"d\\\\e" --autostart"#), "{e}");
    }

    #[test]
    fn an_entry_turned_off_by_the_desktop_counts_as_off() {
        let e = super::desktop_entry(std::path::Path::new("/usr/bin/diskvanguard-tray"));
        assert!(super::entry_on(&e));
        assert!(!super::entry_on(&format!("{e}Hidden = true\n")));
        assert!(!super::entry_on(&e.replace("enabled=true", "enabled=false")));
    }

    #[test]
    fn autostart_survives_an_upgrade_while_running() {
        let p = |s: &str| super::installed(s.into());
        assert_eq!(p("/no/such/diskvanguard-tray (deleted)"), std::path::Path::new("/no/such/diskvanguard-tray"));
        assert_eq!(p("/no/such/diskvanguard-tray"), std::path::Path::new("/no/such/diskvanguard-tray"));
    }
}
