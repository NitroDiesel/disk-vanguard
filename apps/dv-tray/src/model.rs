//! What the tray shows for a status snapshot: the icon colour and number, the tooltip, the menu's drive lines and the
//! notifications. Platform-neutral, so it is unit-tested on every host.

use dv_report::status::{Condition, DriveStatus, Snapshot, TempWord};

/// The icon colour: the worst state of any drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Grey: no snapshot, an old one (the monitor stopped), no drives, or none that could be read. A disk that is
    /// asleep is not one of those.
    NoData,
    /// Green.
    Ok,
    /// Amber: a health warning, or a drive running warm.
    Warning,
    /// Red: critical health, or a drive over its critical temperature.
    Problem,
}

/// Everything the tray displays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub level: Level,
    /// The hottest drive's temperature, shown as digits on the icon. Disks that are asleep do not count.
    pub temp: Option<i16>,
    /// `false` when the snapshot is missing or old: the menu then offers to set up the monitor.
    pub monitor_running: bool,
    /// One line per drive for the menu (or a single explanation).
    pub lines: Vec<String>,
    drives: Vec<Line>,
}

/// A drive line in parts, so the model name can be shortened to fit a tooltip while the numbers stay.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Line {
    head: String,
    model: String,
    tail: String,
    level: Level,
}

impl Line {
    fn text(&self, model_chars: usize) -> String {
        format!("{}{}{}", self.head, shorten(&self.model, model_chars), self.tail)
    }
}

/// `s` cut to `n` characters, ending in "…" when cut.
fn shorten(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut t: String = s.chars().take(n.saturating_sub(1)).collect();
    t.push('…');
    t
}

pub const NOT_RUNNING: &str = "The background monitor is not running";

fn drive_level(d: &DriveStatus) -> Level {
    // The temperature of a sleeping disk is from before it slept, so it says nothing about now. Its health does.
    let temp = if d.asleep { TempWord::Normal } else { d.temp_state };
    match (d.condition, temp) {
        (Condition::Critical, _) | (_, TempWord::Critical) => Level::Problem,
        (Condition::Warning, _) | (_, TempWord::Warning) => Level::Warning,
        // Nothing is known about it, which is not the same as healthy.
        (Condition::Unknown, TempWord::Unknown) => Level::NoData,
        _ => Level::Ok,
    }
}

fn drive_line(d: &DriveStatus) -> Line {
    let mut parts = Vec::new();
    if let Some(h) = d.health {
        parts.push(format!("{h}%"));
    }
    match d.temp_c {
        Some(t) if d.asleep => parts.push(format!("was {t} °C")),
        Some(t) => parts.push(format!("{t} °C")),
        None => {}
    }
    if d.asleep {
        parts.push("asleep".into());
    } else if parts.is_empty() {
        parts.push("no health data".into());
    }
    let mut tail = format!(": {}", parts.join(" · "));
    let level = drive_level(d);
    match level {
        Level::Problem => tail.push_str(" (problem)"),
        Level::Warning => tail.push_str(" (warning)"),
        _ => {}
    }
    Line { head: format!("Disk {} ", d.index), model: d.model.trim().to_string(), tail, level }
}

/// The view of `snapshot` at time `now_s` (Unix seconds).
pub fn view(snapshot: Option<&Snapshot>, now_s: u64) -> View {
    let Some(s) = snapshot.filter(|s| !s.is_stale(now_s)) else {
        return View { level: Level::NoData, temp: None, monitor_running: false, lines: vec![NOT_RUNNING.into()], drives: vec![] };
    };
    if s.drives.is_empty() {
        return View { level: Level::NoData, temp: None, monitor_running: true, lines: vec!["No drives found".into()], drives: vec![] };
    }
    let drives: Vec<Line> = s.drives.iter().map(drive_line).collect();
    View {
        level: s.drives.iter().map(drive_level).max().unwrap_or(Level::Ok),
        temp: s.drives.iter().filter(|d| !d.asleep).filter_map(|d| d.temp_c).max(),
        monitor_running: true,
        lines: drives.iter().map(|l| l.text(usize::MAX)).collect(),
        drives,
    }
}

impl View {
    /// The tooltip, at most `max` characters (Windows allows 127). Model names are shortened first; drives that
    /// still do not fit are summed up as "+N more". The worst drives come first, so they are never the ones left out.
    pub fn tooltip(&self, max: usize) -> String {
        if self.drives.is_empty() {
            return shorten(&format!("Disk Vanguard\n{}", self.lines.join("\n")), max);
        }
        let mut drives: Vec<&Line> = self.drives.iter().collect();
        drives.sort_by_key(|l| std::cmp::Reverse(l.level));
        let n = drives.len();
        for keep in (1..=n).rev() {
            let more = if keep < n { format!("\n+{} more", n - keep) } else { String::new() };
            let fixed: usize = drives[..keep].iter().map(|l| l.head.chars().count() + l.tail.chars().count()).sum::<usize>()
                + (keep - 1)
                + more.chars().count();
            let longest = drives[..keep].iter().map(|l| l.model.chars().count()).max().unwrap_or(0);
            // The largest model length that fits, but never below 8 characters unless the names are that short.
            let budget = (0..=longest).rev().find(|&m| fixed + drives[..keep].iter().map(|l| l.model.chars().count().min(m)).sum::<usize>() <= max);
            if let Some(m) = budget.filter(|&m| m >= 8.min(longest)) {
                let text: Vec<String> = drives[..keep].iter().map(|l| l.text(m)).collect();
                return text.join("\n") + &more;
            }
        }
        shorten(&self.lines.join("\n"), max)
    }
}

/// A desktop notification to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub title: String,
    pub body: String,
    pub level: Level,
}

/// Remembers which snapshot was already announced, so each event is shown once, and the temperature alerts of the
/// previous snapshot: the monitor repeats a temperature alert every cycle while a drive stays hot, but the tray only
/// announces it when it starts or gets worse.
#[derive(Debug, Default)]
pub struct Notifier {
    seen: Option<u64>,
    /// Per drive (its serial field, or its number when that is empty): 1 warning, 2 critical.
    hot: std::collections::HashMap<String, u8>,
}

/// How bad a temperature alert is ("temperature 56°C (Warning)" is 1, "(Critical)" is 2); `None` for other events.
fn temp_rank(event: &str) -> Option<u8> {
    event.starts_with("temperature").then(|| if event.contains("(Critical)") { 2 } else { 1 })
}

impl Notifier {
    /// The notification for a fresh snapshot that carries events and has not been announced yet.
    pub fn check(&mut self, s: &Snapshot, now_s: u64) -> Option<Note> {
        if s.is_stale(now_s) || self.seen == Some(s.time_s) {
            return None;
        }
        self.seen = Some(s.time_s);
        let mut hot = std::collections::HashMap::new();
        let mut hit: Vec<(&DriveStatus, Vec<&str>)> = Vec::new();
        for d in &s.drives {
            let mut new = Vec::new();
            let key = if d.serial.trim().is_empty() { d.index.to_string() } else { d.serial.clone() };
            for e in &d.events {
                match temp_rank(e) {
                    Some(rank) => {
                        if rank > self.hot.get(&key).copied().unwrap_or(0) {
                            new.push(e.as_str());
                        }
                        hot.insert(key.clone(), rank);
                    }
                    None => new.push(e.as_str()),
                }
            }
            if !new.is_empty() {
                hit.push((d, new));
            }
        }
        self.hot = hot;
        let level = hit.iter().map(|(d, _)| drive_level(d).max(Level::Warning)).max()?;
        let body: Vec<String> = hit.iter().map(|(d, ev)| format!("Disk {} {}: {}", d.index, d.model.trim(), ev.join("; "))).collect();
        let title = if level == Level::Problem { "Disk Vanguard: drive problem" } else { "Disk Vanguard: drive warning" };
        // Windows shows at most 255 characters.
        Some(Note { title: title.into(), body: shorten(&body.join("\n"), 255), level })
    }
}

/// Notes on their way to the desktop. Each snapshot is announced once, so a note that cannot be shown yet (the
/// notification service is still starting, or restarts) has to wait here.
#[derive(Debug, Default)]
pub struct Outbox(std::collections::VecDeque<Note>);

impl Outbox {
    /// More notes than this are not worth showing at once; the oldest go first.
    const MAX: usize = 5;

    pub fn extend(&mut self, notes: impl IntoIterator<Item = Note>) {
        self.0.extend(notes);
        self.0.drain(..self.0.len().saturating_sub(Self::MAX));
    }

    /// Shows the waiting notes, oldest first, up to the first that fails.
    pub fn deliver<E>(&mut self, mut show: impl FnMut(&Note) -> Result<(), E>) -> Result<(), E> {
        while let Some(n) = self.0.front() {
            show(n)?;
            self.0.pop_front();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dv_report::status::VERSION;

    fn drive(index: u32, model: &str, health: Option<u8>, temp: Option<i16>, condition: Condition, temp_state: TempWord) -> DriveStatus {
        DriveStatus { index, model: model.into(), serial: format!("FAKE-{index}"), health, condition, temp_c: temp, temp_state, problems: 0, ..Default::default() }
    }

    fn snap(drives: Vec<DriveStatus>) -> Snapshot {
        Snapshot { version: VERSION, time_s: 1000, interval_s: 600, drives }
    }

    #[test]
    fn worst_state_and_hottest_drive() {
        let s = snap(vec![
            drive(0, "Samsung SSD 990 PRO 2TB", Some(100), Some(41), Condition::Good, TempWord::Normal),
            drive(1, "WDC WD40EFRX", Some(62), Some(38), Condition::Warning, TempWord::Normal),
        ]);
        let v = view(Some(&s), 1000);
        assert_eq!(v.level, Level::Warning);
        assert_eq!(v.temp, Some(41));
        assert!(v.monitor_running);
        assert_eq!(v.lines[0], "Disk 0 Samsung SSD 990 PRO 2TB: 100% · 41 °C");
        assert_eq!(v.lines[1], "Disk 1 WDC WD40EFRX: 62% · 38 °C (warning)");

        let hot = snap(vec![drive(0, "X", None, Some(75), Condition::Unknown, TempWord::Critical)]);
        assert_eq!(view(Some(&hot), 1000).level, Level::Problem);
        let unknown = snap(vec![drive(0, "X", None, None, Condition::Unknown, TempWord::Unknown)]);
        let v = view(Some(&unknown), 1000);
        assert_eq!((v.level, v.temp), (Level::NoData, None), "an unreadable drive is not shown as healthy");
        assert_eq!(v.lines[0], "Disk 0 X: no health data");
    }

    #[test]
    fn a_sleeping_disk_shows_its_last_values_and_is_neither_grey_nor_hot() {
        let asleep = |health, temp, condition, temp_state| DriveStatus { asleep: true, ..drive(1, "WDC WD40EFRX", health, temp, condition, temp_state) };
        let one = |d| view(Some(&snap(vec![d])), 1000);
        let v = one(asleep(Some(100), Some(38), Condition::Good, TempWord::Normal));
        assert_eq!((v.level, v.temp), (Level::Ok, None), "an old temperature is not the icon's number");
        assert_eq!(v.tooltip(127), "Disk 1 WDC WD40EFRX: 100% · was 38 °C · asleep");
        let v = one(asleep(Some(40), Some(38), Condition::Critical, TempWord::Normal));
        assert_eq!(v.level, Level::Problem, "bad health does not get better by sleeping");
        assert_eq!(v.lines[0], "Disk 1 WDC WD40EFRX: 40% · was 38 °C · asleep (problem)");
        assert_eq!(one(asleep(Some(100), Some(70), Condition::Good, TempWord::Critical)).level, Level::Ok, "it cooled down");
        let v = one(asleep(None, None, Condition::Unknown, TempWord::Unknown));
        assert_eq!((v.level, v.lines[0].as_str()), (Level::Ok, "Disk 1 WDC WD40EFRX: asleep"), "not read since the monitor was set up");

        let s = snap(vec![asleep(Some(100), Some(60), Condition::Good, TempWord::Warning), drive(0, "X", Some(99), Some(41), Condition::Good, TempWord::Normal)]);
        let v = view(Some(&s), 1000);
        assert_eq!((v.level, v.temp), (Level::Ok, Some(41)));
        assert_eq!(Notifier::default().check(&s, 1000), None);
    }

    #[test]
    fn missing_or_old_snapshot_means_monitor_not_running() {
        let v = view(None, 1000);
        assert_eq!((v.level, v.monitor_running), (Level::NoData, false));
        assert!(v.tooltip(127).contains(NOT_RUNNING));
        let s = snap(vec![drive(0, "X", Some(90), Some(30), Condition::Good, TempWord::Normal)]);
        assert!(view(Some(&s), 1000 + 3 * 600 + 60).monitor_running);
        assert!(!view(Some(&s), 1000 + 3 * 600 + 61).monitor_running);
        let empty = view(Some(&snap(vec![])), 1000);
        assert_eq!((empty.level, empty.monitor_running), (Level::NoData, true));
    }

    #[test]
    fn tooltip_fits_windows_limit() {
        let one = snap(vec![drive(0, "Samsung SSD 990 PRO 2TB", Some(100), Some(41), Condition::Good, TempWord::Normal)]);
        assert_eq!(view(Some(&one), 1000).tooltip(127), "Disk 0 Samsung SSD 990 PRO 2TB: 100% · 41 °C");

        let long = "A Very Long Enterprise Model Name That Goes On And On";
        let many = snap((0..8).map(|i| drive(i, long, Some(99), Some(40), Condition::Good, TempWord::Normal)).collect());
        let t = view(Some(&many), 1000).tooltip(127);
        assert!(t.chars().count() <= 127, "{} chars: {t}", t.chars().count());
        assert!(t.contains("more"), "{t}");
        // Every shown line keeps its numbers.
        for l in t.lines().filter(|l| l.starts_with("Disk")) {
            assert!(l.ends_with("99% · 40 °C"), "{l}");
        }

        // The failing drive is the last one, and still shown.
        let mut failing = many.clone();
        failing.drives[7].condition = Condition::Critical;
        let t = view(Some(&failing), 1000).tooltip(127);
        assert!(t.starts_with("Disk 7") && t.contains("(problem)") && t.chars().count() <= 127, "{t}");

        let three = snap((0..3).map(|i| drive(i, long, Some(99), Some(40), Condition::Good, TempWord::Normal)).collect());
        let t = view(Some(&three), 1000).tooltip(127);
        assert!(t.chars().count() <= 127 && t.lines().count() == 3 && t.contains('…'), "{t}");
    }

    #[test]
    fn notifies_once_per_snapshot() {
        let mut s = snap(vec![drive(0, "X", Some(80), Some(40), Condition::Good, TempWord::Normal)]);
        let mut n = Notifier::default();
        assert_eq!(n.check(&s, 1000), None, "no events, nothing to say");
        s.time_s = 1600;
        s.drives[0].events = vec!["health dropped 90% -> 80%".into()];
        let note = n.check(&s, 1600).unwrap();
        assert_eq!(note.level, Level::Warning);
        assert_eq!(note.body, "Disk 0 X: health dropped 90% -> 80%");
        assert_eq!(n.check(&s, 1700), None, "same snapshot again");
        s.time_s = 2200;
        s.drives[0].temp_state = TempWord::Critical;
        assert_eq!(n.check(&s, 2200).unwrap().title, "Disk Vanguard: drive problem");
        s.time_s = 2800;
        assert_eq!(n.check(&s, 2800 + 10_000), None, "an old snapshot is not announced");
    }

    #[test]
    fn a_drive_that_stays_hot_is_announced_once() {
        let mut s = snap(vec![drive(0, "X", Some(100), Some(56), Condition::Good, TempWord::Warning)]);
        let mut n = Notifier::default();
        s.drives[0].events = vec!["temperature 56°C (Warning)".into()];
        assert!(n.check(&s, s.time_s).is_some(), "first time hot");
        s.time_s += 600;
        s.drives[0].events = vec!["temperature 57°C (Warning)".into()];
        assert_eq!(n.check(&s, s.time_s), None, "still hot, same state");
        s.time_s += 600;
        s.drives[0].events = vec!["temperature 66°C (Critical)".into()];
        assert!(n.check(&s, s.time_s).is_some(), "got worse");
        s.time_s += 600;
        s.drives[0].events = vec!["temperature 58°C (Warning)".into()];
        assert_eq!(n.check(&s, s.time_s), None, "cooling down is not worse");
        s.time_s += 600;
        s.drives[0].events = vec![];
        assert_eq!(n.check(&s, s.time_s), None, "cooled down");
        s.time_s += 600;
        s.drives[0].events = vec!["temperature 66°C (Critical)".into()];
        assert!(n.check(&s, s.time_s).is_some(), "hot again after cooling down");
    }

    #[test]
    fn a_note_waits_until_it_can_be_shown() {
        let note = |n: usize| Note { title: n.to_string(), body: String::new(), level: Level::Problem };
        let mut o = Outbox::default();
        o.extend([note(1), note(2)]);
        assert_eq!(o.deliver(|_| Err("not up yet")), Err("not up yet"));
        // The first gets through, the second fails and is tried again without repeating the first.
        let mut seen = Vec::new();
        assert!(o.deliver(|n| { seen.push(n.title.clone()); if seen.len() < 2 { Ok(()) } else { Err(()) } }).is_err());
        assert!(o.deliver(|n| { seen.push(n.title.clone()); Ok::<_, ()>(()) }).is_ok());
        assert_eq!(seen, ["1", "2", "2"]);
        assert!(o.deliver(|_| Err("nothing left to fail")).is_ok());
        // Without a notification service at all, the newest ones are kept.
        (0..20).for_each(|n| o.extend([note(n)]));
        let mut left = Vec::new();
        let _ = o.deliver(|n| { left.push(n.title.clone()); Ok::<_, ()>(()) });
        assert_eq!(left, ["15", "16", "17", "18", "19"]);
    }
}
