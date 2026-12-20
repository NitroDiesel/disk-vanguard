//! Hardware RAID members through vendor command-line tools that the user installed themselves.
//!
//! Supported tools (all optional, all detected at runtime, none bundled):
//! * Broadcom / LSI MegaRAID: `storcli64` / `storcli` (and Dell `perccli64`). JSON output, so it is parsed exactly.
//! * HPE Smart Array: `ssacli`. Text output, parsed line by line.
//!
//! Only `show` commands are run. The command line is built from a fixed list; there is no path that passes a
//! `set`, `add`, `delete`, `start`, `stop` or `flash` verb.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use dv_core::{BusKind, Drive, Identity, MediaKind, ScsiHealth, SmartSource};
use serde_json::Value;

/// One physical disk behind a RAID controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub tool: &'static str,
    /// Location as the tool names it, e.g. "/c0/e252/s3" or "1I:1:2".
    pub location: String,
    pub model: String,
    pub serial: String,
    pub firmware: String,
    pub state: String,
    pub size_bytes: u64,
    pub media_errors: Option<u64>,
    pub other_errors: Option<u64>,
    pub predictive_failures: Option<u64>,
    pub temperature_c: Option<i16>,
    pub smart_alert: bool,
    pub ssd: bool,
}

impl Member {
    /// As a drive record for the common views. Failure prediction maps to the SCSI informational exception.
    pub fn to_drive(&self) -> Drive {
        let identity = Identity {
            model: self.model.clone(),
            serial: self.serial.clone(),
            firmware: self.firmware.clone(),
            capacity_bytes: self.size_bytes,
            bus: BusKind::Scsi,
            media: if self.ssd { MediaKind::Ssd } else { MediaKind::Hdd },
            rpm: None,
            trim: None,
        };
        let h = ScsiHealth {
            ie_asc: (self.smart_alert || self.predictive_failures.unwrap_or(0) > 0).then_some(0x5D),
            ie_ascq: None,
            uncorrected_read: self.media_errors,
            uncorrected_write: None,
            uncorrected_verify: None,
            percent_used: None,
            temperature_c: self.temperature_c,
            reference_temperature_c: None,
            power_on_hours: None,
            start_stop_cycles: None,
        };
        Drive::new(identity, SmartSource::Scsi(h))
    }
}

fn find(names: &[&str], dirs: &[&str]) -> Option<PathBuf> {
    let mut c: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).filter(|d| d.is_absolute()).flat_map(|d| names.iter().map(move |n| d.join(n))).collect()).unwrap_or_default();
    for d in dirs {
        for n in names {
            c.push(Path::new(d).join(n));
        }
    }
    c.into_iter().find(|p| p.is_absolute() && p.is_file())
}

fn run(exe: &Path, args: &[&str]) -> Option<String> {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = Command::new(exe).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let start = std::time::Instant::now();
    let timeout = Duration::from_secs(60);
    // Drain while the tool runs. A controller inventory can exceed the OS pipe buffer.
    let stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        const LIMIT: u64 = 8 << 20;
        let mut out = Vec::new();
        if stdout.take(LIMIT + 1).read_to_end(&mut out).is_ok() && out.len() as u64 <= LIMIT {
            let _ = tx.send(out);
        }
    });
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    String::from_utf8(rx.recv_timeout(timeout.saturating_sub(start.elapsed())).ok()?).ok()
}

/// Every member any installed tool reports.
pub fn scan() -> Vec<Member> {
    let mut v = Vec::new();
    let ext = if cfg!(windows) { ".exe" } else { "" };
    let storcli: Vec<String> = ["storcli64", "storcli", "perccli64", "perccli"].iter().map(|n| format!("{n}{ext}")).collect();
    let storcli_refs: Vec<&str> = storcli.iter().map(String::as_str).collect();
    if let Some(exe) = find(&storcli_refs, &[r"C:\Program Files\Broadcom\storcli", "/opt/MegaRAID/storcli", "/opt/MegaRAID/perccli"])
        && let Some(out) = run(&exe, &["/call/eall/sall", "show", "all", "J"]) {
            v.extend(parse_storcli(&out));
        }
    let ssacli = format!("ssacli{ext}");
    if let Some(exe) = find(&[&ssacli], &[r"C:\Program Files\Smart Storage Administrator\ssacli\bin", "/usr/sbin"])
        && let Some(out) = run(&exe, &["ctrl", "all", "show", "config", "detail"]) {
            v.extend(parse_ssacli(&out));
        }
    v
}

fn size_to_bytes(s: &str) -> u64 {
    let s = s.trim();
    let (num, unit) = s.split_at(s.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(s.len()));
    let n: f64 = num.trim().parse().unwrap_or(0.0);
    let m = match unit.trim().to_ascii_uppercase().as_str() {
        "TB" => 1e12,
        "GB" => 1e9,
        "MB" => 1e6,
        _ => 1.0,
    };
    (n * m) as u64
}

/// Parses `storcli /call/eall/sall show all J`.
pub fn parse_storcli(json: &str) -> Vec<Member> {
    let Ok(v) = serde_json::from_str::<Value>(json) else { return Vec::new() };
    let mut out = Vec::new();
    for ctrl in v.get("Controllers").and_then(Value::as_array).into_iter().flatten() {
        let Some(data) = ctrl.get("Response Data").and_then(Value::as_object) else { continue };
        for (key, val) in data {
            // Summary rows live under "Drive /c0/e252/s3"; details under "Drive /c0/e252/s3 - Detailed Information".
            if !key.starts_with("Drive /") || key.contains("Detailed") {
                continue;
            }
            let loc = key.trim_start_matches("Drive ").to_string();
            let row = val.as_array().and_then(|a| a.first());
            let detail = data.get(&format!("{key} - Detailed Information"));
            let state_blk = detail.and_then(|d| d.get(format!("{key} State")));
            let attrs = detail.and_then(|d| d.get(format!("{key} Device attributes")));
            let gs = |o: Option<&Value>, k: &str| o.and_then(|x| x.get(k)).and_then(Value::as_str).map(|s| s.trim().to_string());
            let gn = |o: Option<&Value>, k: &str| o.and_then(|x| x.get(k)).and_then(|x| x.as_u64().or_else(|| x.as_str().and_then(|s| s.trim().parse().ok())));
            let temp = gs(state_blk, "Drive Temperature").and_then(|t| t.split('C').next().and_then(|n| n.trim().parse::<i16>().ok()));
            out.push(Member {
                tool: "storcli",
                location: loc,
                model: gs(row, "Model").unwrap_or_default(),
                serial: gs(attrs, "SN").unwrap_or_default(),
                firmware: gs(attrs, "Firmware Revision").unwrap_or_default(),
                state: gs(row, "State").unwrap_or_default(),
                size_bytes: gs(row, "Size").map(|s| size_to_bytes(&s)).unwrap_or(0),
                media_errors: gn(state_blk, "Media Error Count"),
                other_errors: gn(state_blk, "Other Error Count"),
                predictive_failures: gn(state_blk, "Predictive Failure Count"),
                temperature_c: temp,
                smart_alert: gs(state_blk, "S.M.A.R.T alert flagged by drive").is_some_and(|s| s.eq_ignore_ascii_case("yes")),
                ssd: gs(row, "Med").is_some_and(|s| s == "SSD"),
            });
        }
    }
    out
}

/// Parses `ssacli ctrl all show config detail` (physicaldrive blocks).
pub fn parse_ssacli(text: &str) -> Vec<Member> {
    let mut out = Vec::new();
    let mut cur: Option<Member> = None;
    for line in text.lines() {
        let t = line.trim();
        if let Some(loc) = t.strip_prefix("physicaldrive ") {
            if let Some(m) = cur.take() {
                out.push(m);
            }
            cur = Some(Member {
                tool: "ssacli",
                location: loc.split_whitespace().next().unwrap_or("").to_string(),
                model: String::new(),
                serial: String::new(),
                firmware: String::new(),
                state: String::new(),
                size_bytes: 0,
                media_errors: None,
                other_errors: None,
                predictive_failures: None,
                temperature_c: None,
                smart_alert: false,
                ssd: false,
            });
            continue;
        }
        let Some(m) = cur.as_mut() else { continue };
        let Some((k, v)) = t.split_once(':') else { continue };
        let v = v.trim();
        match k.trim() {
            "Status" => m.state = v.to_string(),
            "Model" => m.model = v.split_whitespace().collect::<Vec<_>>().join(" "),
            "Serial Number" => m.serial = v.to_string(),
            "Firmware Revision" => m.firmware = v.to_string(),
            "Size" => m.size_bytes = size_to_bytes(v),
            "Current Temperature (C)" => m.temperature_c = v.parse().ok(),
            "Interface Type" => m.ssd = v.contains("Solid State"),
            "Drive exposed to OS" | "Logical/Physical Block Size" => {}
            _ if k.trim().starts_with("Predictive Failure") => m.smart_alert = !v.eq_ignore_ascii_case("ok"),
            _ => {}
        }
        if k.trim() == "Status" && v.to_ascii_lowercase().contains("predictive failure") {
            m.smart_alert = true;
        }
    }
    if let Some(m) = cur {
        out.push(m);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const STORCLI: &str = r#"{"Controllers":[{"Command Status":{"Controller":0,"Status":"Success"},"Response Data":{
      "Drive /c0/e252/s0":[{"EID:Slt":"252:0","DID":7,"State":"Onln","DG":0,"Size":"3.637 TB","Intf":"SATA","Med":"HDD","Model":"ST4000NM0035-1V4107"}],
      "Drive /c0/e252/s0 - Detailed Information":{
        "Drive /c0/e252/s0 State":{"Shield Counter":0,"Media Error Count":12,"Other Error Count":0,"Drive Temperature":" 34C (93.20 F)","Predictive Failure Count":1,"S.M.A.R.T alert flagged by drive":"No"},
        "Drive /c0/e252/s0 Device attributes":{"SN":"ZC1234AB","Firmware Revision":"TNC3"}}}}]}"#;

    #[test]
    fn storcli_members() {
        let m = parse_storcli(STORCLI);
        assert_eq!(m.len(), 1);
        let x = &m[0];
        assert_eq!((x.location.as_str(), x.model.as_str(), x.serial.as_str()), ("/c0/e252/s0", "ST4000NM0035-1V4107", "ZC1234AB"));
        assert_eq!((x.media_errors, x.predictive_failures, x.temperature_c), (Some(12), Some(1), Some(34)));
        assert_eq!(x.size_bytes, 3_637_000_000_000);
        let d = x.to_drive();
        assert_eq!(d.temperature_c, Some(34));
        let r = dv_core::assess(&d, &dv_core::HealthParams::default());
        assert!(r.health.unwrap() < 100, "predictive failure lowers health");
    }

    #[test]
    fn ssacli_members() {
        let t = "Smart Array P420i in Slot 0\n   physicaldrive 1I:1:1 (port 1I:box 1:bay 1, SAS HDD, 600 GB, OK)\n      Status: OK\n      Size: 600 GB\n      Firmware Revision: HPD4\n      Serial Number: 6SL1ABCD\n      Model: HP      EG0600FBDSR\n      Current Temperature (C): 31\n   physicaldrive 1I:1:2 (port 1I:box 1:bay 2, SAS HDD, 600 GB, Predictive Failure)\n      Status: Predictive Failure\n      Model: HP      EG0600FBDSR\n";
        let m = parse_ssacli(t);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].model, "HP EG0600FBDSR");
        assert_eq!(m[0].temperature_c, Some(31));
        assert!(!m[0].smart_alert);
        assert!(m[1].smart_alert);
    }

    #[test]
    fn inventory_larger_than_the_pipe_is_drained_while_running() {
        // Re-run this test binary as a hardware-free helper.
        if std::env::args().any(|s| s == "--nocapture") {
            print!("{}", "x".repeat(256 * 1024));
            return;
        }
        let out = run(&std::env::current_exe().unwrap(), &["--exact", "tests::inventory_larger_than_the_pipe_is_drained_while_running", "--nocapture"]).unwrap();
        assert!(out.len() >= 256 * 1024);
    }

    #[test]
    fn garbage_is_empty() {
        assert!(parse_storcli("nope").is_empty());
        assert!(parse_storcli("{}").is_empty());
        assert!(parse_ssacli("").is_empty());
    }
}
