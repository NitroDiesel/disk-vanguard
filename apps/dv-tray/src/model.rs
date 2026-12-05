//! What the tray shows for a status snapshot: the icon colour and number, the tooltip, the menu's drive lines and the
//! notifications. Platform-neutral, so it is unit-tested on every host.

use dv_report::status::{Condition, DriveStatus, Snapshot, TempWord};

/// The icon colour: the worst state of any drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Grey: no snapshot, an old one (the monitor stopped), or no drives.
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
    /// The hottest drive's temperature, shown as digits on the icon.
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
    match (d.condition, d.temp_state) {
        (Condition::Critical, _) | (_, TempWord::Critical) => Level::Problem,
        (Condition::Warning, _) | (_, TempWord::Warning) => Level::Warning,
        _ => Level::Ok,
    }
}

fn drive_line(d: &DriveStatus) -> Line {
    let mut parts = Vec::new();
    if let Some(h) = d.health {
        parts.push(format!("{h}%"));
    }
    if let Some(t) = d.temp_c {
        parts.push(format!("{t} °C"));
    }
    if parts.is_empty() {
        parts.push("no health data".into());
    }
    let mut tail = format!(": {}", parts.join(" · "));
    match drive_level(d) {
        Level::Problem => tail.push_str(" (problem)"),
        Level::Warning => tail.push_str(" (warning)"),
        _ => {}
    }
    Line { head: format!("Disk {} ", d.index), model: d.model.trim().to_string(), tail }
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
        temp: s.drives.iter().filter_map(|d| d.temp_c).max(),
        monitor_running: true,
        lines: drives.iter().map(|l| l.text(usize::MAX)).collect(),
        drives,
    }
}

impl View {
    /// The tooltip, at most `max` characters (Windows allows 127). Model names are shortened first; drives that
    /// still do not fit are summed up as "+N more".
    pub fn tooltip(&self, max: usize) -> String {
        if self.drives.is_empty() {
            return shorten(&format!("Disk Vanguard\n{}", self.lines.join("\n")), max);
        }
        let n = self.drives.len();
        for keep in (1..=n).rev() {
            let more = if keep < n { format!("\n+{} more", n - keep) } else { String::new() };
            let fixed: usize = self.drives[..keep].iter().map(|l| l.head.chars().count() + l.tail.chars().count()).sum::<usize>()
                + (keep - 1)
                + more.chars().count();
            let longest = self.drives[..keep].iter().map(|l| l.model.chars().count()).max().unwrap_or(0);
            // The largest model length that fits, but never below 8 characters unless the names are that short.
            let budget = (0..=longest).rev().find(|&m| fixed + self.drives[..keep].iter().map(|l| l.model.chars().count().min(m)).sum::<usize>() <= max);
            if let Some(m) = budget.filter(|&m| m >= 8.min(longest)) {
                let text: Vec<String> = self.drives[..keep].iter().map(|l| l.text(m)).collect();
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
    hot: std::collections::HashMap<String, String>,
}

/// A temperature alert without its figures ("temperature 56°C (Warning)" -> "temperature °C (Warning)"), so the same
/// state at a slightly different temperature counts as already announced.
fn temp_key(event: &str) -> Option<String> {
    event.starts_with("temperature").then(|| event.chars().filter(|c| !c.is_ascii_digit()).collect())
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
            for e in &d.events {
                match temp_key(e) {
                    Some(k) => {
                        if self.hot.get(&d.serial) != Some(&k) {
                            new.push(e.as_str());
                        }
                        hot.insert(d.serial.clone(), k);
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

#[cfg(test)]
mod tests {
    use super::*;
    use dv_report::status::VERSION;

    fn drive(index: u32, model: &str, health: Option<u8>, temp: Option<i16>, condition: Condition, temp_state: TempWord) -> DriveStatus {
        DriveStatus { index, model: model.into(), serial: format!("FAKE-{index}"), health, condition, temp_c: temp, temp_state, problems: 0, events: vec![] }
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
        assert_eq!((v.level, v.temp), (Level::Ok, None));
        assert_eq!(v.lines[0], "Disk 0 X: no health data");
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
        s.drives[0].events = vec![];
        assert_eq!(n.check(&s, s.time_s), None, "cooled down");
        s.time_s += 600;
        s.drives[0].events = vec!["temperature 66°C (Critical)".into()];
        assert!(n.check(&s, s.time_s).is_some(), "hot again after cooling down");
    }
}
