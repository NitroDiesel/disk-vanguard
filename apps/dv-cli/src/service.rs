//! Installs `dvg watch` as an always-on background monitor: a Windows scheduled task that starts at boot as
//! SYSTEM, or a systemd service on Linux. Uninstall removes exactly what install created.

pub const TASK_NAME: &str = "Disk Vanguard Monitor";
pub const UNIT_PATH: &str = "/etc/systemd/system/disk-vanguard.service";

/// The `watch` arguments the service runs with.
pub fn watch_args(interval: u64, webhook: Option<&str>) -> Vec<String> {
    let mut v = vec!["watch".to_string(), "--interval".to_string(), interval.to_string()];
    if let Some(w) = webhook {
        v.push("--webhook".into());
        v.push(w.into());
    }
    v
}

/// `schtasks` arguments to create the boot-time task.
pub fn windows_install_args(exe: &str, args: &[String]) -> Vec<String> {
    let quoted: Vec<String> = args.iter().map(|a| if a.contains(' ') { format!("\\\"{a}\\\"") } else { a.clone() }).collect();
    vec![
        "/Create".into(),
        "/TN".into(),
        TASK_NAME.into(),
        "/SC".into(),
        "ONSTART".into(),
        "/RU".into(),
        "SYSTEM".into(),
        "/RL".into(),
        "HIGHEST".into(),
        "/TR".into(),
        format!("\"{exe}\" {}", quoted.join(" ")),
        "/F".into(),
    ]
}

/// `schtasks` arguments to start the task now, so the monitor runs without waiting for the next boot.
pub fn windows_run_args() -> Vec<String> {
    vec!["/Run".into(), "/TN".into(), TASK_NAME.into()]
}

pub fn windows_uninstall_args() -> Vec<String> {
    vec!["/Delete".into(), "/TN".into(), TASK_NAME.into(), "/F".into()]
}

/// systemd unit text.
pub fn systemd_unit(exe: &str, args: &[String]) -> String {
    format!(
        "[Unit]\nDescription=Disk Vanguard storage monitor\nAfter=local-fs.target\n\n[Service]\nType=simple\nExecStart={exe} {}\nRestart=on-failure\nNice=10\nIOSchedulingClass=idle\nProtectHome=yes\nNoNewPrivileges=yes\nStateDirectory=disk-vanguard\nStateDirectoryMode=0755\n\n[Install]\nWantedBy=multi-user.target\n",
        args.join(" ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_and_unit_contents() {
        let a = watch_args(300, Some("https://ntfy.sh/x"));
        let w = windows_install_args(r"C:\Program Files\Disk Vanguard\dvg.exe", &a);
        assert!(w.contains(&"ONSTART".to_string()) && w.contains(&"SYSTEM".to_string()));
        assert!(w.iter().any(|x| x.starts_with("\"C:\\Program Files\\Disk Vanguard\\dvg.exe\" watch --interval 300")));
        let u = systemd_unit("/usr/bin/dvg", &a);
        assert!(u.contains("ExecStart=/usr/bin/dvg watch --interval 300 --webhook https://ntfy.sh/x"));
        assert!(u.contains("NoNewPrivileges=yes"));
        // The root service keeps its files in /var/lib/disk-vanguard (ProtectHome hides /root), readable by users.
        assert!(u.contains("StateDirectory=disk-vanguard\nStateDirectoryMode=0755\n"));
        assert_eq!(windows_run_args(), ["/Run", "/TN", TASK_NAME]);
    }
}
