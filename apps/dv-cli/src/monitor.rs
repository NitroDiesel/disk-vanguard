//! Short-lived state for the continuous monitor. A single missed poll can be a transient probe failure.
use std::collections::{HashMap, VecDeque};
use dv_history::Record;
use dv_detect::Detected;
use dv_report::notify::{self, Reached, WebhookError};
use dv_report::status::{Condition, DriveStatus};

struct Seen {
    /// The history sample of the last check that read it; unknown if only an earlier run of the monitor did.
    last: Option<Record>,
    status: DriveStatus,
    serial: String,
    ssd: bool,
    missed: bool,
}

type Key = (String, String);

#[derive(Default)]
pub struct Baseline {
    previous: HashMap<Key, Seen>,
    current: HashMap<Key, Seen>,
}

impl Baseline {
    pub fn observe(&mut self, status: &DriveStatus, serial: &str, remote_path: &str, ssd: bool, last: Record) -> Option<Record> {
        let key = (status.serial.clone(), remote_path.to_owned());
        let prev = self.previous.remove(&key);
        self.current.insert(key, Seen { last: Some(last), status: status.clone(), serial: serial.to_owned(), ssd, missed: false });
        prev.and_then(|p| p.last)
    }

    /// A disk that is asleep: it is still there, and its last-known values stand. `saved` is the snapshot from before
    /// this run of the monitor, for a disk that has been asleep since. `None` for a disk nothing is known about, not
    /// even its model.
    pub fn asleep(&mut self, d: &Detected, saved: &[DriveStatus]) -> Option<DriveStatus> {
        // The key of a disk that was never read. It changes once the disk is read, so nothing is remembered under it.
        let unread = format!("disk-{:016x}", d.slot);
        let known = self.previous.iter().find(|(_, s)| s.status.slot == d.slot).map(|(k, _)| k.clone());
        let status = if let Some(key) = known {
            let mut seen = self.previous.remove(&key)?;
            seen.missed = false;
            let status = seen.status.clone();
            self.current.insert(key, seen);
            status
        } else if let Some(s) = saved.iter().find(|s| s.slot == d.slot && s.serial != unread) {
            let remote_path = if d.via == "ssh" { d.path.clone() } else { String::new() };
            self.current.insert((s.serial.clone(), remote_path), Seen { last: None, status: s.clone(), serial: String::new(), ssd: false, missed: false });
            s.clone()
        } else if !d.drive.identity.model.is_empty() {
            DriveStatus { model: d.drive.identity.model.clone(), serial: unread, slot: d.slot, ..Default::default() }
        } else {
            return None;
        };
        Some(DriveStatus { index: d.index, asleep: true, events: Vec::new(), ..status })
    }

    /// Whether the last check that read the drive in this slot found an SSD, which need not be spared.
    pub fn is_ssd(&self, slot: u64) -> bool {
        self.previous.values().any(|s| s.status.slot == slot && s.ssd)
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
                index: drive.status.index, model: format!("{} (missing)", drive.status.model), serial: key.0,
                condition: Condition::Warning,
                events: vec!["drive not detected for two consecutive checks".into()], ..Default::default()
            };
            missing.push((status, drive.serial));
        }
        std::mem::swap(&mut self.current, &mut self.previous);
        missing.sort_by_key(|(d, _)| d.index);
        missing
    }
}

/// Alerts whose webhook call failed, for example because the monitor started before the network. The next checks try them
/// again. They live in memory only, so a restart of the monitor loses them.
#[derive(Default)]
pub struct Outbox(VecDeque<Alert>);

struct Alert {
    status: DriveStatus,
    serial: String,
    time_s: u64,
    attempts: u32,
}

impl Outbox {
    /// The oldest alerts make room beyond this many.
    const MAX: usize = 50;
    /// An alert is dropped after this many attempts that sent the request: it may have arrived each time, or the server
    /// does not want it. Attempts that sent nothing do not count.
    const ATTEMPTS: u32 = 5;

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn push(&mut self, status: &DriveStatus, serial: &str, time_s: u64) {
        self.0.push_back(Alert { status: status.clone(), serial: serial.to_owned(), time_s, attempts: 0 });
        self.0.drain(..self.0.len().saturating_sub(Self::MAX));
    }

    /// Sends what is waiting, oldest first, with `post` (plain text, JSON).
    pub fn send(&mut self, now_s: u64, mut post: impl FnMut(&str, &str) -> Result<(), WebhookError>) {
        let mut kept = VecDeque::new();
        while let Some(mut a) = self.0.pop_front() {
            let DriveStatus { model, index, health, temp_c, .. } = &a.status;
            let mut events = a.status.events.clone();
            let late = now_s.saturating_sub(a.time_s) / 60;
            if late > 0 {
                events.push(format!("sent late, detected {late} min ago"));
            }
            let json = notify::payload(model, &a.serial, *index, *health, *temp_c, &events);
            let Err(e) = post(&format!("Drive {index} {model}: {}", events.join("; ")), &json) else { continue };
            eprintln!("webhook failed: {e}");
            a.attempts += u32::from(e.reached != Reached::Nothing);
            if a.attempts < Self::ATTEMPTS {
                kept.push_back(a);
            }
            // Without an answer, the others would only wait for the same timeout.
            if e.reached != Reached::Refused {
                break;
            }
        }
        kept.append(&mut self.0);
        self.0 = kept;
    }
}

/// Runs the alert command and queues the webhook call for a drive with events.
pub fn deliver(exec: Option<&str>, outbox: Option<&mut Outbox>, status: &DriveStatus, serial: &str, time_s: u64) {
    let DriveStatus { model, index, events, .. } = status;
    if events.is_empty() {
        return;
    }
    if let Some(cmd) = exec
        && let Err(e) = notify::run_command(cmd, *index, model, serial, events)
    {
        eprintln!("alert command failed: {e}");
    }
    if let Some(outbox) = outbox {
        outbox.push(status, serial, time_s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dv_report::status::TempWord;

    fn sample() -> DriveStatus {
        DriveStatus {
            index: 1, model: "Example".into(), serial: "disk-001".into(), health: Some(95),
            condition: Condition::Good, temp_c: Some(30), temp_state: TempWord::Normal, problems: 0, events: vec![], asleep: false, slot: 11,
        }
    }

    #[test]
    fn a_single_miss_preserves_history_and_two_emit_one_private_warning() {
        let mut b = Baseline::default();
        let mut d = sample();
        let last = Record { health: d.health, ..Default::default() };
        assert_eq!(b.observe(&d, "FAKE", "", false, last), None);
        assert!(b.finish_poll().is_empty());
        assert!(b.finish_poll().is_empty());
        d.index = 7;
        assert_eq!(b.observe(&d, "FAKE", "", false, last), Some(last));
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

    /// A disk in `slot` that the system found asleep.
    fn sleeper(slot: u64, model: &str) -> Detected {
        dv_report::isolate_data_dir();
        let identity = dv_core::Identity { model: model.into(), ..Default::default() };
        let drive = dv_core::Drive::new(identity, dv_core::SmartSource::None);
        Detected { index: 4, path: "test".into(), via: "descriptor", drive, notes: vec![dv_detect::ASLEEP.into()], slot }
    }

    #[test]
    fn a_sleeping_disk_keeps_its_values_and_is_not_missing() {
        let mut b = Baseline::default();
        let d = DriveStatus { events: vec!["status became CRITICAL".into()], ..sample() };
        let last = Record { health: d.health, ..Default::default() };
        b.observe(&d, "FAKE", "", false, last);
        assert!(b.finish_poll().is_empty());
        for _ in 0..5 {
            let s = b.asleep(&sleeper(11, "What the system calls it"), &[]).unwrap();
            assert_eq!(s, DriveStatus { index: 4, asleep: true, ..sample() }, "the values of the last reading, without its events");
            assert!(b.finish_poll().is_empty(), "asleep is not missing");
        }
        // Missed once, then asleep: the count starts again.
        assert!(b.finish_poll().is_empty());
        assert!(b.asleep(&sleeper(11, ""), &[]).is_some());
        assert!(b.finish_poll().is_empty());
        assert!(b.finish_poll().is_empty());
        assert!(b.asleep(&sleeper(11, ""), &[]).is_some());
        assert!(b.finish_poll().is_empty());
        // Awake again: compared with the sample from before it slept.
        assert_eq!(b.observe(&d, "FAKE", "", false, Record::default()), Some(last));
        assert!(b.finish_poll().is_empty());
        // Unplugged while asleep: that is still noticed.
        assert!(b.asleep(&sleeper(11, ""), &[]).is_some());
        assert!(b.finish_poll().is_empty());
        assert!(b.finish_poll().is_empty());
        assert_eq!(b.finish_poll().len(), 1);
    }

    /// The rest of a check: no history sample, no alert, no "problem saving", but a line in the snapshot.
    #[test]
    fn a_sleeping_disk_leaves_no_trace_in_the_history() {
        let mut b = Baseline::default();
        b.observe(&sample(), "FAKE", "", false, Record::default());
        assert!(b.finish_poll().is_empty());
        let mut d = sleeper(11, "Example HD FAKE");
        d.drive.identity.serial = "FAKE-ASLEEP-1".into();
        let file = dv_report::history_path(&d);
        assert!(file.starts_with(std::env::temp_dir()), "{}", file.display());
        let (drives, failed) = crate::check_drives(vec![d, sleeper(99, "")], &mut b, &[], &mut |_, _, _| panic!("alert for a sleeping disk"));
        assert_eq!(drives, [DriveStatus { index: 4, asleep: true, ..sample() }], "the one without a name is left out");
        assert!(!failed && !file.exists());
        assert!(b.finish_poll().is_empty());
    }

    #[test]
    fn another_disk_asleep_in_the_same_place_is_not_taken_for_the_one_before() {
        let mut b = Baseline::default();
        b.observe(&sample(), "FAKE", "", false, Record::default());
        assert!(b.finish_poll().is_empty());
        for missed in 1..=2 {
            let s = b.asleep(&sleeper(12, "Other"), &[]).unwrap();
            assert_eq!((s.model.as_str(), s.health, s.asleep), ("Other", None, true));
            assert_eq!(b.finish_poll().len(), missed - 1);
        }
    }

    #[test]
    fn a_restarted_monitor_knows_sleeping_disks_from_the_last_snapshot() {
        let mut b = Baseline::default();
        let saved = [DriveStatus { slot: 10, ..sample() }, DriveStatus { asleep: true, ..sample() }];
        let s = b.asleep(&sleeper(11, "What the system calls it"), &saved).unwrap();
        assert_eq!(s, DriveStatus { index: 4, asleep: true, ..sample() });
        assert!(b.finish_poll().is_empty());
        // It wakes: the caller has to take the previous sample from the history file.
        assert_eq!(b.observe(&sample(), "FAKE", "", false, Record::default()), None);
        assert!(b.finish_poll().is_empty());
        // Nothing at all is known about this one, so there is nothing to show.
        assert_eq!(b.asleep(&sleeper(99, ""), &saved), None);
        // Known by the system's name only, also from the snapshot. It gets its own key once it is read, so it must not
        // count as missing then.
        let unread = b.asleep(&sleeper(98, "Unread"), &saved).unwrap();
        assert_eq!(b.asleep(&sleeper(98, "Unread"), std::slice::from_ref(&unread)), Some(unread));
        b.observe(&sample(), "FAKE", "", false, Record::default());
        assert!(b.finish_poll().is_empty());
        for _ in 0..3 {
            b.observe(&sample(), "FAKE", "", false, Record::default());
            assert!(b.finish_poll().is_empty());
        }
    }

    #[test]
    fn ssds_are_known_after_the_first_reading() {
        let mut b = Baseline::default();
        b.observe(&sample(), "FAKE", "", true, Record::default());
        b.finish_poll();
        assert!(b.is_ssd(11) && !b.is_ssd(12));
        b.observe(&sample(), "FAKE", "", false, Record::default());
        b.finish_poll();
        assert!(!b.is_ssd(11));
    }

    #[test]
    fn alerts_wait_for_the_network_and_give_up_on_a_server_that_refuses_them() {
        let alert = |n: u32| DriveStatus { index: n, events: vec!["status became CRITICAL".into()], ..sample() };
        let error = |reached| Err(WebhookError { message: "test".into(), reached });
        let mut o = Outbox::default();
        for n in 1..=3 {
            o.push(&alert(n), "FAKE", 1000);
        }
        // No network: one attempt each time, and nothing lost however long it takes.
        let mut calls = 0;
        for _ in 0..20 {
            o.send(1000, |_, _| { calls += 1; error(Reached::Nothing) });
        }
        assert_eq!((calls, o.0.len()), (20, 3));
        // The connection fails after the first: the rest keep their order.
        let mut sent = Vec::new();
        o.send(1000, |t, _| if sent.is_empty() { sent.push(t.to_owned()); Ok(()) } else { error(Reached::Nothing) });
        assert_eq!(sent, ["Drive 1 Example: status became CRITICAL"]);
        // Later they arrive, and say that they are late.
        o.send(1000 + 25 * 60, |t, json| { sent.push(t.to_owned()); assert!(json.contains("detected 25 min ago")); Ok(()) });
        assert_eq!(sent[1..], ["Drive 2 Example: status became CRITICAL; sent late, detected 25 min ago", "Drive 3 Example: status became CRITICAL; sent late, detected 25 min ago"]);
        assert!(o.is_empty());

        // An alert the server refuses does not hold up the next one, and is dropped in the end.
        o.push(&alert(1), "FAKE", 1000);
        for round in 1..=Outbox::ATTEMPTS {
            o.push(&alert(2), "FAKE", 1000);
            let mut good = 0;
            o.send(1000, |t, _| if t.starts_with("Drive 1") { error(Reached::Refused) } else { good += 1; Ok(()) });
            assert_eq!((good, o.is_empty()), (1, round == Outbox::ATTEMPTS));
        }

        // A server that takes the message but answers too late does not get it for ever.
        o.push(&alert(1), "FAKE", 1000);
        let mut calls = 0;
        (0..20).for_each(|_| o.send(1000, |_, _| { calls += 1; error(Reached::Unknown) }));
        assert_eq!((calls, o.is_empty()), (Outbox::ATTEMPTS, true));

        (0..60).for_each(|n| o.push(&alert(n), "FAKE", 1000));
        assert_eq!((o.0.len(), o.0[0].status.index), (Outbox::MAX, 10), "the newest are kept");
    }

    #[test]
    fn matching_remote_serials_are_tracked_independently() {
        let mut b = Baseline::default();
        let d = sample();
        for host in ["nas-a", "nas-b"] {
            b.observe(&d, "FAKE", host, false, Record::default());
        }
        assert!(b.finish_poll().is_empty());
        for missed in 1..=2 {
            b.observe(&d, "FAKE", "nas-a", false, Record::default());
            assert_eq!(b.finish_poll().len(), missed - 1);
        }
    }
}
