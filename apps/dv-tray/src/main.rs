// No console window on Windows: the tray agent starts at sign-in.
#![cfg_attr(windows, windows_subsystem = "windows")]
// Other systems get only `--self-test`; the menu, actions and notifications are unused there.
#![cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
//! `diskvanguard-tray`: drive status in the notification area.
//!
//! The tray agent runs as the signed-in user and never touches drives. It shows what the background monitor
//! (`dvg watch`, set up by `dvg service install`) writes to `status.json` after every cycle: an icon tinted by the
//! worst drive state with the hottest drive's temperature, a tooltip and menu with one line per drive, and a
//! notification when something gets worse.
//!
//! ```text
//! diskvanguard-tray               show the icon
//! diskvanguard-tray --autostart   the same, started at sign-in (exits if the user turned that off)
//! diskvanguard-tray --self-test   print what the tray would show, and the icons as text; changes nothing
//! ```

mod autostart;
mod icon;
mod model;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod win;

use std::path::PathBuf;
use std::process::ExitCode;

use model::{Level, View};

/// How often the status file is read again.
pub const REFRESH_SECONDS: u64 = 15;

pub const OPEN: u32 = 1;
pub const SETUP: u32 = 2;
pub const AUTOSTART: u32 = 3;
pub const EXIT: u32 = 4;
/// Drive lines (disabled) use ids from here on.
pub const LINE: u32 = 100;

/// One menu line, independent of the platform's menu types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Action(u32, &'static str),
    Info(u32, String),
    Check(u32, &'static str, bool),
    Separator,
}

/// The menu for `view`.
pub fn menu(view: &View, autostart: bool) -> Vec<Item> {
    let mut v = vec![Item::Action(OPEN, "Open Disk Vanguard"), Item::Separator];
    v.extend(view.lines.iter().enumerate().map(|(i, l)| Item::Info(LINE + i as u32, l.clone())));
    if !view.monitor_running {
        v.push(Item::Action(SETUP, "Set up background monitor…"));
    }
    v.push(Item::Separator);
    v.push(Item::Check(AUTOSTART, "Start at login", autostart));
    v.push(Item::Action(EXIT, "Exit"));
    v
}

/// What happened after a menu choice.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Continue,
    Exit,
    /// Something could not be started; show this to the user.
    Failed(String),
}

/// A program installed next to this one (`diskvanguard`, `dvg`).
fn sibling(name: &str) -> PathBuf {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join(&file))).unwrap_or_else(|| PathBuf::from(file))
}

/// Starts `cmd` without waiting for it; a thread collects its exit so no zombie is left on Linux.
fn spawn(mut cmd: std::process::Command) -> Result<(), String> {
    let mut child = cmd.spawn().map_err(|e| format!("{}: {e}", cmd.get_program().to_string_lossy()))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Carries out menu choice `id`.
pub fn act(id: u32) -> Outcome {
    let r = match id {
        // The desktop app asks for Administrator (UAC) or root (pkexec) itself every time it starts.
        OPEN => spawn(std::process::Command::new(sibling("diskvanguard"))),
        SETUP => setup_monitor(),
        AUTOSTART => autostart::set(!autostart::enabled()).map_err(|e| format!("Start at login: {e}")),
        EXIT => return Outcome::Exit,
        _ => Ok(()),
    };
    match r {
        Ok(()) => Outcome::Continue,
        Err(e) => Outcome::Failed(e),
    }
}

/// Runs `dvg service install` with full rights: through the UAC prompt on Windows, polkit's `pkexec` on Linux.
fn setup_monitor() -> Result<(), String> {
    let dvg = sibling("dvg");
    #[cfg(windows)]
    {
        if dv_win::elevation::relaunch_elevated(&dvg, "service install") { Ok(()) } else { Err("the background monitor was not set up".into()) }
    }
    #[cfg(not(windows))]
    {
        let mut cmd = std::process::Command::new("pkexec");
        cmd.arg(dvg).args(["service", "install"]);
        spawn(cmd)
    }
}

pub fn now_s() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The current view from the newest status file.
pub fn current() -> (Option<dv_report::status::Snapshot>, View) {
    let s = dv_report::status::read_newest();
    let now = now_s();
    let v = model::view(s.as_ref(), now);
    (s, v)
}

/// Prints what the tray would show and the icons as text. Reads only.
fn self_test() -> ExitCode {
    for size in [16, 20, 24, 32] {
        for level in [Level::NoData, Level::Ok, Level::Warning, Level::Problem] {
            if icon::render(size, level, Some(41)).len() != (size * size * 4) as usize {
                println!("icon {size} px {level:?}: wrong size");
                return ExitCode::from(1);
            }
        }
    }
    let (_, v) = current();
    println!("status files: {}", dv_report::status::status_candidates().iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "));
    println!("state: {:?}, icon text \"{}\"", v.level, icon::label(v.temp));
    println!("tooltip:\n{}\n", v.tooltip(127));
    println!("menu:");
    for item in menu(&v, autostart::enabled()) {
        match item {
            Item::Action(_, l) => println!("  {l}"),
            Item::Info(_, l) => println!("  ({l})"),
            Item::Check(_, l, on) => println!("  [{}] {l}", if on { 'x' } else { ' ' }),
            Item::Separator => println!("  ----"),
        }
    }
    println!("\nicon, 16 px:\n{}", icon::ascii(16, &icon::render(16, v.level, v.temp), v.level));
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    if has("--version") {
        println!("diskvanguard-tray {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if has("--self-test") {
        return self_test();
    }
    if let Some(a) = args.iter().find(|a| *a != "--autostart") {
        eprintln!("unknown argument {a}\nusage: diskvanguard-tray [--autostart | --self-test | --version]");
        return ExitCode::from(2);
    }
    if has("--autostart") && autostart::opted_out() {
        return ExitCode::SUCCESS;
    }
    run()
}

#[cfg(windows)]
fn run() -> ExitCode {
    win::run()
}

#[cfg(target_os = "linux")]
fn run() -> ExitCode {
    linux::run()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn run() -> ExitCode {
    eprintln!("diskvanguard-tray runs on Windows and Linux");
    ExitCode::from(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_offers_setup_only_without_a_monitor() {
        let stopped = model::view(None, 0);
        let m = menu(&stopped, false);
        assert!(m.contains(&Item::Action(SETUP, "Set up background monitor…")));
        assert!(m.contains(&Item::Info(LINE, model::NOT_RUNNING.into())));
        assert_eq!(m.first(), Some(&Item::Action(OPEN, "Open Disk Vanguard")));
        assert_eq!(m.last(), Some(&Item::Action(EXIT, "Exit")));

        let s = dv_report::status::Snapshot { version: 1, time_s: 10, interval_s: 600, drives: vec![] };
        let running = model::view(Some(&s), 10);
        let m = menu(&running, true);
        assert!(!m.iter().any(|i| matches!(i, Item::Action(SETUP, _))));
        assert!(m.contains(&Item::Check(AUTOSTART, "Start at login", true)));
    }

    #[test]
    fn siblings_sit_next_to_this_program() {
        let p = sibling("dvg");
        assert!(p.file_name().unwrap().to_string_lossy().starts_with("dvg"));
        assert_eq!(p.parent(), std::env::current_exe().unwrap().parent());
    }
}
