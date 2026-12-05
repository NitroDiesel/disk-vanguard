//! "Start at login" for the current user. Windows: the `Run` value "Disk Vanguard Tray" under HKCU. Linux:
//! `~/.config/autostart/diskvanguard-tray.desktop`. Both start the tray with `--autostart`.
//!
//! On Windows the installer can also add the value for every user (HKLM). A user cannot remove that one, so turning
//! the option off then leaves a per-user marker file, and a copy started with `--autostart` exits at once.

use std::io;
use std::path::PathBuf;

pub const NAME: &str = "Disk Vanguard Tray";

fn exe() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("diskvanguard-tray"))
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
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("autostart").join("diskvanguard-tray.desktop"))
}

/// The autostart entry for `exe` (freedesktop Desktop Entry; the path is quoted as the spec requires).
#[cfg_attr(windows, allow(dead_code))]
pub fn desktop_entry(exe: &std::path::Path) -> String {
    let quoted = exe.display().to_string().replace('\\', "\\\\").replace('"', "\\\"").replace('`', "\\`").replace('$', "\\$");
    format!(
        "[Desktop Entry]\nType=Application\nName={NAME}\nComment=Drive status in the notification area\nExec=\"{quoted}\" --autostart\nIcon=diskvanguard\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
    )
}

#[cfg(not(windows))]
pub fn enabled() -> bool {
    desktop_file().and_then(|p| std::fs::read_to_string(p).ok()).is_some_and(|t| !t.lines().any(|l| l.trim() == "Hidden=true"))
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
}
