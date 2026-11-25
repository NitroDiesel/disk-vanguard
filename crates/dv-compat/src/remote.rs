//! NAS and remote Linux hosts over SSH. Synology DSM, QNAP QTS, TrueNAS, Unraid, OpenMediaVault and most Linux
//! servers ship smartmontools, so Disk Vanguard can read every disk in a NAS from the user's workstation. Nothing has
//! to be installed on the NAS.
//!
//! Safety:
//! - The system `ssh` client runs with `BatchMode=yes`, so it never prompts. The user's own keys and `~/.ssh/config`
//!   apply. Disk Vanguard never sees or stores a password.
//! - The remote command line is built only from the read-only allow-list in this crate, plus device names and types
//!   reported by the NAS. The NAS is untrusted: names and types are validated against a strict character set before
//!   they are used, because ssh passes the command to a remote shell.
//! - The host must look like `[user@]host[:port]`. It never starts with `-`, and it comes after `--`, so it cannot be
//!   read as an ssh option.

use std::path::PathBuf;
use std::time::Duration;

use dv_core::Drive;
use serde_json::Value;

use crate::{parse, run_with_timeout};

/// A remote host reachable with the user's SSH configuration.
#[derive(Debug, Clone)]
pub struct Remote {
    host: String,
    port: Option<u16>,
    sudo: bool,
    ssh: PathBuf,
}

/// One remote disk as reported by `smartctl --scan-open`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteDevice {
    pub name: String,
    pub dev_type: String,
}

/// `[user@]host`: letters, digits, `.`, `-`, `_` and one optional `user@`. IPv6 in brackets is allowed.
pub fn valid_host(h: &str) -> bool {
    let (user, host) = h.split_once('@').unwrap_or(("", h));
    let ok_user = user.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    let ok_host = if let Some(v6) = host.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
        !v6.is_empty() && v6.chars().all(|c| c.is_ascii_hexdigit() || c == ':')
    } else {
        !host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c))
    };
    !h.starts_with('-') && ok_user && ok_host && h.len() <= 255
}

/// Device node from the remote: an absolute path of `[A-Za-z0-9/_-]` (e.g. `/dev/sata1`, `/dev/nvme0`).
pub fn valid_device(d: &str) -> bool {
    d.starts_with("/dev/") && d.len() <= 64 && !d.contains("..") && d.chars().all(|c| c.is_ascii_alphanumeric() || "/_-".contains(c))
}

/// Device type from the remote: `[a-z0-9,+_]` (e.g. `sat`, `nvme`, `megaraid,3`, `sat+megaraid,0`).
pub fn valid_type(t: &str) -> bool {
    !t.is_empty() && t.len() <= 32 && t.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || ",+_".contains(c))
}

impl Remote {
    /// `target` is `[user@]host[:port]`. `sudo` prefixes `sudo -n`; some NAS systems only allow root to use smartctl.
    pub fn new(target: &str, sudo: bool) -> Result<Self, String> {
        let (host, port) = match target.rsplit_once(':') {
            Some((h, p)) if !h.ends_with(']') || h.starts_with('[') => match p.parse::<u16>() {
                Ok(p) if !target.starts_with('[') || h.ends_with(']') => (h, Some(p)),
                _ => (target, None),
            },
            _ => (target, None),
        };
        if !valid_host(host) {
            return Err(format!("not a valid host: {target}"));
        }
        let ssh = if cfg!(windows) {
            std::env::var_os("SystemRoot").map(|r| PathBuf::from(r).join(r"System32\OpenSSH\ssh.exe")).filter(|p| p.is_file()).unwrap_or_else(|| "ssh".into())
        } else {
            "ssh".into()
        };
        Ok(Self { host: host.to_string(), port, sudo, ssh })
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    /// The argument vector passed to `ssh` for a smartctl call (exposed for tests).
    pub fn ssh_args(&self, smartctl_args: &[&str]) -> Result<Vec<String>, String> {
        for a in smartctl_args {
            if !(crate::ALLOWED.contains(a) || valid_device(a) || valid_type(a)) {
                return Err(format!("refusing to pass {a} to the remote host"));
            }
        }
        let mut v: Vec<String> = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=10"].map(String::from).to_vec();
        if let Some(p) = self.port {
            v.push("-p".into());
            v.push(p.to_string());
        }
        v.push("--".into());
        v.push(self.host.clone());
        if self.sudo {
            v.push("sudo".into());
            v.push("-n".into());
        }
        v.push("smartctl".into());
        v.extend(smartctl_args.iter().map(|s| s.to_string()));
        Ok(v)
    }

    fn call(&self, smartctl_args: &[&str]) -> Result<String, String> {
        let args = self.ssh_args(smartctl_args)?;
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        run_with_timeout(&self.ssh, &refs, Duration::from_secs(45)).map_err(|e| e.replace("compatibility backend", "ssh"))
    }

    /// Disks the remote smartctl can open.
    pub fn scan(&self) -> Result<Vec<RemoteDevice>, String> {
        let out = self.call(&["--scan-open", "--json=c"])?;
        if out.trim().is_empty() {
            return Err(format!("no answer from {} (check the SSH key, and that smartctl is installed; try --sudo)", self.host));
        }
        Ok(parse_scan(&out))
    }

    /// Reads one remote disk (read-only options; sleeping disks are not woken).
    pub fn read(&self, d: &RemoteDevice) -> Result<Drive, String> {
        if !valid_device(&d.name) || !valid_type(&d.dev_type) {
            return Err("invalid device".into());
        }
        let out = self.call(&["--json=c", "-i", "-H", "-A", "-n", "standby", "-d", &d.dev_type, &d.name])?;
        parse(&out)
    }
}

/// Parses `smartctl --scan-open --json`, keeping only entries whose name and type pass validation.
pub fn parse_scan(json: &str) -> Vec<RemoteDevice> {
    let Ok(v) = serde_json::from_str::<Value>(json) else { return Vec::new() };
    v.get("devices")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|d| {
            let name = d.get("name")?.as_str()?;
            let t = d.get("type")?.as_str()?;
            (valid_device(name) && valid_type(t)).then(|| RemoteDevice { name: name.into(), dev_type: t.into() })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_validation() {
        for ok in ["nas", "admin@nas.local", "root@192.168.1.20", "[fe80::1]", "u_1@my-nas"] {
            assert!(valid_host(ok), "{ok}");
        }
        for bad in ["-oProxyCommand=x", "nas;reboot", "a b", "nas$(id)", "", "x@-y@z", "nas|x"] {
            assert!(!valid_host(bad), "{bad}");
        }
    }

    #[test]
    fn port_parsing() {
        let r = Remote::new("admin@nas:2222", false).unwrap();
        assert_eq!((r.host(), r.port), ("admin@nas", Some(2222)));
        assert!(Remote::new("nas;rm -rf /", false).is_err());
    }

    #[test]
    fn untrusted_scan_output_is_filtered() {
        let j = r#"{"devices":[{"name":"/dev/sata1","type":"sat"},{"name":"/dev/nvme0","type":"nvme"},
            {"name":"/dev/sda; reboot","type":"sat"},{"name":"/dev/sdb","type":"sat`id`"},{"name":"/etc/passwd","type":"ata"},
            {"name":"/dev/../etc","type":"ata"},{"name":"/dev/bus/0","type":"megaraid,3"}]}"#;
        let d = parse_scan(j);
        let names: Vec<&str> = d.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["/dev/sata1", "/dev/nvme0", "/dev/bus/0"]);
        assert!(parse_scan("garbage").is_empty());
    }

    #[test]
    fn ssh_command_is_fixed_and_read_only() {
        let r = Remote::new("root@nas", true).unwrap();
        let a = r.ssh_args(&["--json=c", "-i", "-H", "-A", "-n", "standby", "-d", "sat", "/dev/sata1"]).unwrap();
        let i = a.iter().position(|x| x == "--").unwrap();
        assert_eq!(&a[i..], ["--", "root@nas", "sudo", "-n", "smartctl", "--json=c", "-i", "-H", "-A", "-n", "standby", "-d", "sat", "/dev/sata1"]);
        assert!(a.contains(&"BatchMode=yes".to_string()));
        for bad in [["-t", "long"], ["-s", "off"], ["-X", "/dev/sda"], ["-o", "on"]] {
            assert!(r.ssh_args(&bad).is_err(), "{bad:?}");
        }
    }
}
