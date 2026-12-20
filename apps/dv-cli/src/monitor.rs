//! Short-lived state for the continuous monitor. A single missed poll can be a transient probe failure.
use std::collections::HashMap;
use dv_history::Record;
use dv_report::status::{Condition, DriveStatus, TempWord};

struct Seen {
    last: Record,
    index: u32,
    model: String,
    serial: String,
    missed: bool,
}

type Key = (String, String);

#[derive(Default)]
pub struct Baseline {
    previous: HashMap<Key, Seen>,
    current: HashMap<Key, Seen>,
}

impl Baseline {
    pub fn observe(&mut self, status: &DriveStatus, serial: &str, remote_path: &str, last: Record) -> Option<Record> {
        let key = (status.serial.clone(), remote_path.to_owned());
        let prev = self.previous.remove(&key);
        self.current.insert(key, Seen {
            last, index: status.index, model: status.model.clone(), serial: serial.to_owned(), missed: false,
        });
        prev.map(|p| p.last)
    }

    /// Emit a single warning after two misses. No stale temperature, health or history sample is invented.
    pub fn finish_poll(&mut self) -> Vec<(DriveStatus, String)> {
        let mut missing = Vec::new();
        for (key, mut drive) in self.previous.drain() {
            if !drive.missed {
                drive.missed = true;
                self.current.insert(key, drive);
                continue;
            }
            let status = DriveStatus {
                index: drive.index, model: format!("{} (missing)", drive.model), serial: key.0,
                condition: Condition::Warning, health: None, temp_state: TempWord::Unknown,
                temp_c: None, problems: 0, events: vec!["drive not detected for two consecutive checks".into()],
            };
            missing.push((status, drive.serial));
        }
        std::mem::swap(&mut self.current, &mut self.previous);
        missing.sort_by_key(|(d, _)| d.index);
        missing
    }
}

pub fn deliver(exec: Option<&str>, hook: Option<&str>, status: &DriveStatus, serial: &str) {
    use dv_report::notify;
    let DriveStatus { model, index, health, temp_c, events, .. } = status;
    if events.is_empty() {
        return;
    }
    if let Some(cmd) = exec
        && let Err(e) = notify::run_command(cmd, *index, model, serial, events)
    {
        eprintln!("alert command failed: {e}");
    }
    if let Some(url) = hook {
        let json = notify::payload(model, serial, *index, *health, *temp_c, events);
        let plain = format!("Drive {index} {model}: {}", events.join("; "));
        if let Err(e) = notify::webhook(url, &plain, &json) {
            eprintln!("webhook failed: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> DriveStatus {
        DriveStatus {
            index: 1, model: "Example".into(), serial: "disk-001".into(), health: Some(95),
            condition: Condition::Good, temp_c: Some(30), temp_state: TempWord::Normal, problems: 0, events: vec![],
        }
    }

    #[test]
    fn a_single_miss_preserves_history_and_two_emit_one_private_warning() {
        let mut b = Baseline::default();
        let mut d = sample();
        let last = Record { health: d.health, ..Default::default() };
        assert_eq!(b.observe(&d, "FAKE", "", last), None);
        assert!(b.finish_poll().is_empty());
        assert!(b.finish_poll().is_empty());
        d.index = 7;
        assert_eq!(b.observe(&d, "FAKE", "", last), Some(last));
        assert!(b.finish_poll().is_empty());
        assert!(b.finish_poll().is_empty());
        let warnings = b.finish_poll();
        assert_eq!(warnings.len(), 1);
        let (warning, private) = &warnings[0];
        assert_eq!((warning.index, warning.health, warning.temp_c), (7, None, None));
        assert_eq!(warning.serial, d.serial);
        assert_eq!(private, "FAKE");
        assert_eq!(warning.condition, Condition::Warning);
        assert!(b.finish_poll().is_empty());
    }

    #[test]
    fn matching_remote_serials_are_tracked_independently() {
        let mut b = Baseline::default();
        let d = sample();
        for host in ["nas-a", "nas-b"] {
            b.observe(&d, "FAKE", host, Record::default());
        }
        assert!(b.finish_poll().is_empty());
        for missed in 1..=2 {
            b.observe(&d, "FAKE", "nas-a", Record::default());
            assert_eq!(b.finish_poll().len(), missed - 1);
        }
    }
}
