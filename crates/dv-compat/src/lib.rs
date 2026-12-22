//! Extended compatibility backend.
//!
//! When smartmontools is installed separately, Disk Vanguard can read drives through it: hardware RAID members
//! (`-d megaraid,N`, `-d cciss,N`, ...), exotic USB bridges, and anything the native engine does not reach yet. It also
//! serves as a cross-check of native readings.
//!
//! * It is **never bundled**. It runs as a separate process, so the GPL program does not affect Disk Vanguard's licence.
//! * Only read-only options are ever passed: `--json=c -i -H -A` (plus `-l selftest` / `-l error`), and `-n standby`
//!   so a sleeping disk is not woken. There is no code path that passes `-t`, `-s`, `-X` or `-o`.
//! * The output is parsed as untrusted JSON; missing fields degrade to "unknown", never to a panic.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use dv_core::{BusKind, Drive, Identity, MediaKind, SmartSource};
use dv_proto::ata::smart_data::{Attribute, SmartData};
use dv_proto::nvme::health::HealthLog;
use serde_json::Value;

pub mod drivedb;
pub mod remote;

/// Options Disk Vanguard is allowed to pass. Anything else is rejected before a process is started.
const ALLOWED: &[&str] = &["--json=c", "-i", "-H", "-A", "-n", "standby", "-l", "selftest", "error", "--scan-open", "-d"];

/// The error for a disk that was asleep and therefore not read.
pub const ASLEEP: &str = "asleep, left alone so that it does not spin up";

/// A located smartmontools installation.
#[derive(Debug, Clone)]
pub struct Compat {
    pub exe: PathBuf,
}

impl Compat {
    /// Finds `smartctl` in PATH or the standard install locations.
    pub fn locate() -> Option<Self> {
        let name = if cfg!(windows) { "smartctl.exe" } else { "smartctl" };
        let mut candidates: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).map(|d| d.join(name)).collect()).unwrap_or_default();
        if cfg!(windows) {
            for base in ["ProgramFiles", "ProgramFiles(x86)"] {
                if let Some(b) = std::env::var_os(base) {
                    candidates.push(Path::new(&b).join("smartmontools").join("bin").join(name));
                }
            }
        } else {
            // Linux distributions, FreeBSD / macOS ports, and Homebrew on Apple silicon.
            candidates.extend(["/usr/sbin/smartctl", "/usr/local/sbin/smartctl", "/usr/bin/smartctl", "/opt/homebrew/sbin/smartctl", "/opt/local/sbin/smartctl"].map(PathBuf::from));
        }
        candidates.into_iter().find(|p| p.is_absolute() && p.is_file()).map(|exe| Self { exe })
    }

    /// Device name for a drive index: `/dev/pdN` on Windows, the node itself on Linux.
    pub fn device_for(index: u32, linux_node: Option<&str>) -> String {
        if cfg!(windows) { format!("/dev/pd{index}") } else { linux_node.unwrap_or("/dev/sda").to_string() }
    }

    /// Local disks smartmontools can open (`--scan-open`), with names and types validated like remote ones. Used as
    /// the whole detection path on systems without a native backend (macOS, FreeBSD and other BSDs).
    pub fn scan(&self) -> Result<Vec<remote::RemoteDevice>, String> {
        let out = run_with_timeout(&self.exe, &["--scan-open", "--json=c"], Duration::from_secs(30))?;
        Ok(remote::parse_scan(&out))
    }

    /// Reads one device (optionally with a `-d` type such as `megaraid,3`).
    pub fn read(&self, device: &str, dev_type: Option<&str>) -> Result<Drive, String> {
        if !remote::valid_device(device) || dev_type.is_some_and(|v| !remote::valid_type(v)) {
            return Err("invalid device name or type".into());
        }
        let mut args: Vec<&str> = vec!["--json=c", "-i", "-H", "-A", "-n", "standby"];
        if let Some(t) = dev_type {
            args.push("-d");
            args.push(t);
        }
        for a in &args {
            if !ALLOWED.contains(a) && Some(*a) != dev_type {
                return Err(format!("refusing to pass option {a}"));
            }
        }
        args.push(device);
        let out = run_with_timeout(&self.exe, &args, Duration::from_secs(30))?;
        parse(&out)
    }
}

fn run_with_timeout(exe: &Path, args: &[&str], timeout: Duration) -> Result<String, String> {
    use std::io::Read;
    let mut child = Command::new(exe)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot start compatibility backend: {e}"))?;
    // Drain stdout on its own thread so a large answer cannot fill the pipe and stall the child. The answer is
    // untrusted, so it is capped at 8 MiB.
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if stdout.take((8 << 20) + 1).read_to_end(&mut buf).is_ok() && buf.len() <= 8 << 20 {
            let _ = tx.send(buf);
        }
    });
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("compatibility backend timed out".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.to_string());
            }
        }
    }
    let out = rx.recv_timeout(timeout.saturating_sub(start.elapsed())).map_err(|_| "invalid, oversized or incomplete compatibility backend output")?;
    // smartctl uses its exit code as a bit mask (bit 2 = some commands failed etc.); JSON is still valid then.
    String::from_utf8(out).map_err(|_| "compatibility backend output is not UTF-8".into())
}

fn u(v: &Value, path: &[&str]) -> Option<u64> {
    let mut c = v;
    for p in path {
        c = c.get(p)?;
    }
    c.as_u64().or_else(|| c.as_f64().map(|f| f as u64))
}

fn s<'a>(v: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut c = v;
    for p in path {
        c = c.get(p)?;
    }
    c.as_str()
}

/// Parses `smartctl --json` output into a [`Drive`].
pub fn parse(json: &str) -> Result<Drive, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("invalid JSON from compatibility backend: {e}"))?;
    // With `-n standby` the program stops at a sleeping disk: "Device is in STANDBY mode, exit(2)", also "STANDBY (OS)"
    // or "SLEEP".
    let messages = v.get("smartctl").and_then(|x| x.get("messages")).and_then(Value::as_array);
    let messages = || messages.into_iter().flatten().filter_map(|m| m.get("string")?.as_str());
    if messages().any(|m| m.starts_with("Device is in ") && m.contains(" mode, exit(")) {
        return Err(ASLEEP.into());
    }
    let protocol = s(&v, &["device", "protocol"]).unwrap_or("");
    let rpm = u(&v, &["rotation_rate"]);
    let media = match (protocol, rpm) {
        ("NVMe", _) => MediaKind::Nvme,
        (_, Some(0)) => MediaKind::Ssd,
        (_, Some(r)) if r > 1 => MediaKind::Hdd,
        _ => MediaKind::Unknown,
    };
    let identity = Identity {
        model: s(&v, &["model_name"]).or_else(|| s(&v, &["scsi_model_name"])).unwrap_or("").trim().to_string(),
        serial: s(&v, &["serial_number"]).unwrap_or("").trim().to_string(),
        firmware: s(&v, &["firmware_version"]).unwrap_or("").trim().to_string(),
        capacity_bytes: u(&v, &["user_capacity", "bytes"]).or_else(|| u(&v, &["nvme_total_capacity"])).unwrap_or(0),
        bus: match protocol {
            "NVMe" => BusKind::Nvme,
            "ATA" => BusKind::Sata,
            "SCSI" => BusKind::Scsi,
            _ => BusKind::Unknown,
        },
        media,
        rpm: rpm.filter(|r| *r > 1).map(|r| r.min(u64::from(u16::MAX)) as u16),
        trim: v.get("trim").and_then(|t| t.get("supported")).and_then(Value::as_bool),
    };
    let smart = if let Some(n) = v.get("nvme_smart_health_information_log")
        && ["critical_warning", "percentage_used", "available_spare", "available_spare_threshold"].iter()
            .all(|k| n.get(k).and_then(Value::as_u64).is_some_and(|v| v <= 255))
    {
        let kelvin = |t: &Value| t.as_i64().filter(|c| (-40..=200).contains(c)).map_or(0, |c| (c + 273) as u16);
        let g = |k: &str| u(n, &[k]).unwrap_or(0);
        let mut sensors = [0u16; 8];
        if let Some(arr) = n.get("temperature_sensors").and_then(Value::as_array) {
            for (i, t) in arr.iter().take(8).enumerate() {
                sensors[i] = kelvin(t);
            }
        }
        SmartSource::Nvme(HealthLog {
            critical_warning: g("critical_warning") as u8,
            temperature_k: kelvin(&n["temperature"]),
            available_spare: g("available_spare") as u8,
            available_spare_threshold: g("available_spare_threshold") as u8,
            percentage_used: g("percentage_used").min(255) as u8,
            endurance_group_critical_warning: 0,
            data_units_read: u128::from(g("data_units_read")),
            data_units_written: u128::from(g("data_units_written")),
            host_read_commands: u128::from(g("host_reads")),
            host_write_commands: u128::from(g("host_writes")),
            controller_busy_minutes: u128::from(g("controller_busy_time")),
            power_cycles: u128::from(g("power_cycles")),
            power_on_hours: u128::from(g("power_on_hours")),
            unsafe_shutdowns: u128::from(g("unsafe_shutdowns")),
            media_errors: u128::from(g("media_errors")),
            error_log_entries: u128::from(g("num_err_log_entries")),
            warning_temp_minutes: g("warning_temp_time") as u32,
            critical_temp_minutes: g("critical_comp_time") as u32,
            temp_sensors_k: sensors,
            thermal_transitions: [0; 2],
            thermal_time_s: [0; 2],
        })
    } else if let Some(table) = v.get("ata_smart_attributes").and_then(|a| a.get("table")).and_then(Value::as_array) {
        let mut attributes = [None; 30];
        for (slot, a) in attributes.iter_mut().zip(table.iter()) {
            let raw = u(a, &["raw", "value"]).unwrap_or(0);
            let mut rb = [0u8; 7];
            rb[..6].copy_from_slice(&raw.to_le_bytes()[..6]);
            *slot = Some(Attribute {
                id: u(a, &["id"]).unwrap_or(0) as u8,
                flags: u(a, &["flags", "value"]).unwrap_or(0) as u16,
                current: u(a, &["value"]).unwrap_or(0) as u8,
                worst: u(a, &["worst"]).unwrap_or(0) as u8,
                raw: rb,
                threshold: u(a, &["thresh"]).map(|t| t as u8),
            });
        }
        SmartSource::Ata(SmartData {
            revision: u(&v, &["ata_smart_attributes", "revision"]).unwrap_or(0) as u16,
            attributes,
            offline_status: 0,
            self_test_status: u(&v, &["ata_smart_data", "self_test", "status", "value"]).unwrap_or(0) as u8,
            offline_time_s: 0,
            offline_capability: 0,
            capability: 0,
            error_logging: 0,
            short_test_minutes: u(&v, &["ata_smart_data", "self_test", "polling_minutes", "short"]).unwrap_or(0) as u8,
            extended_test_minutes: u(&v, &["ata_smart_data", "self_test", "polling_minutes", "extended"]).unwrap_or(0) as u16,
            conveyance_test_minutes: 0,
            checksum_ok: true,
        })
    } else {
        SmartSource::None
    };
    if identity.model.is_empty() && matches!(smart, SmartSource::None) {
        return Err(messages().next().unwrap_or("no device data in compatibility backend output").to_string());
    }
    Ok(Drive::new(identity, smart))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NVME: &str = r#"{"device":{"name":"/dev/pd0","protocol":"NVMe"},"model_name":"Samsung SSD 970 EVO Plus 500GB","serial_number":"S4EVNX0T000000A","firmware_version":"2B2QEXM7","nvme_total_capacity":500107862016,"nvme_smart_health_information_log":{"critical_warning":0,"temperature":37,"available_spare":100,"available_spare_threshold":10,"percentage_used":1,"data_units_read":95365929,"data_units_written":24981610,"host_reads":480320728,"host_writes":112850041,"controller_busy_time":1154,"power_cycles":1383,"power_on_hours":1383,"unsafe_shutdowns":58,"media_errors":0,"num_err_log_entries":11498,"warning_temp_time":0,"critical_comp_time":0,"temperature_sensors":[37,36]}}"#;

    const ATA: &str = r#"{"device":{"protocol":"ATA"},"model_name":"WDC WD40EFRX-68N32N0","serial_number":"WD-1","firmware_version":"82.00A82","user_capacity":{"bytes":4000787030016},"rotation_rate":5400,"ata_smart_attributes":{"revision":16,"table":[{"id":5,"value":200,"worst":200,"thresh":140,"flags":{"value":51},"raw":{"value":3}},{"id":194,"value":112,"worst":101,"thresh":0,"flags":{"value":34},"raw":{"value":38}}]}}"#;

    #[test]
    fn parses_nvme() {
        let d = parse(NVME).unwrap();
        assert_eq!(d.identity.serial, "S4EVNX0T000000A");
        assert_eq!(d.identity.capacity_bytes, 500107862016);
        assert_eq!(d.power_on_hours, Some(1383));
        assert_eq!(d.temperature_c, Some(37));
    }

    #[test]
    fn incomplete_logs_do_not_fabricate_health_or_temperatures() {
        let empty = parse(r#"{"model_name":"Example","nvme_smart_health_information_log":{}}"#).unwrap();
        assert_eq!(empty.smart, SmartSource::None);
        let mut v: Value = serde_json::from_str(NVME).unwrap();
        let log = &mut v["nvme_smart_health_information_log"];
        log["temperature"] = Value::from(u64::MAX);
        log["temperature_sensors"][0] = Value::from(u64::MAX);
        assert_eq!(parse(&v.to_string()).unwrap().temperature_c, None);
    }

    #[test]
    fn parses_ata() {
        let d = parse(ATA).unwrap();
        assert_eq!(d.identity.media, MediaKind::Hdd);
        assert_eq!(d.identity.rpm, Some(5400));
        match &d.smart {
            SmartSource::Ata(s) => assert_eq!(s.get(5).unwrap().raw48(), 3),
            _ => panic!("expected ATA data"),
        }
    }

    #[test]
    fn rejects_garbage_and_empty() {
        assert!(parse("not json").is_err());
        assert!(parse("{}").is_err());
        assert!(parse(r#"{"model_name": 5, "ata_smart_attributes": {"table": "x"}}"#).is_err());
    }

    #[test]
    fn a_sleeping_disk_is_told_apart_from_a_broken_one() {
        let answer = |text: &str| parse(&serde_json::json!({
            "smartctl": { "messages": [{ "string": text, "severity": "information" }], "exit_status": 2 },
            "device": { "name": "/dev/sda", "type": "sat", "protocol": "ATA" }
        }).to_string()).unwrap_err();
        for mode in ["STANDBY", "STANDBY (OS)", "SLEEP"] {
            assert_eq!(answer(&format!("Device is in {mode} mode, exit(2)")), ASLEEP);
        }
        assert_eq!(answer("Unable to detect device type"), "Unable to detect device type");
    }

    #[test]
    fn only_read_only_options_are_allowed() {
        for bad in ["-t", "-s", "-X", "-o", "--test=long"] {
            assert!(!ALLOWED.contains(&bad));
        }
    }
}
