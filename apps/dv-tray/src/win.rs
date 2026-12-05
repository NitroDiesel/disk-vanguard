//! The Windows tray: `dv_win::tray` (Shell_NotifyIconW, a popup menu, balloon notifications shown as toasts).

use std::process::ExitCode;

use dv_win::tray::{Event, MenuEntry, Severity, Tray};

use crate::model::{Level, Notifier, View};
use crate::{autostart, icon, Item, Outcome};

/// Windows tooltips hold 127 characters.
const TIP_MAX: usize = 127;

struct State {
    tray: Tray,
    notifier: Notifier,
    /// What the icon shows now: state, temperature and pixel size; re-rendered only when one changes.
    icon: (Level, Option<i16>, u32),
    tip: String,
}

impl State {
    /// Reads the status file and updates the icon, the tooltip and notifications.
    fn refresh(&mut self) -> View {
        let (snapshot, view) = crate::current();
        let size = self.tray.icon_size();
        let want = (view.level, view.temp, size);
        if want != self.icon && self.tray.set_icon(&icon::render(size, view.level, view.temp), size).is_ok() {
            self.icon = want;
        }
        let tip = view.tooltip(TIP_MAX);
        if tip != self.tip && self.tray.set_tip(&tip).is_ok() {
            self.tip = tip;
        }
        if let Some(note) = snapshot.and_then(|s| self.notifier.check(&s, crate::now_s())) {
            let severity = if note.level == Level::Problem { Severity::Error } else { Severity::Warning };
            let _ = self.tray.notify(&note.title, &note.body, severity);
        }
        view
    }
}

fn entries(items: Vec<Item>) -> Vec<MenuEntry> {
    items
        .into_iter()
        .map(|i| match i {
            Item::Action(id, label) => MenuEntry::Item { id, label: label.into(), enabled: true, checked: false },
            Item::Info(id, label) => MenuEntry::Item { id, label, enabled: false, checked: false },
            Item::Check(id, label, on) => MenuEntry::Item { id, label: label.into(), enabled: true, checked: on },
            Item::Separator => MenuEntry::Separator,
        })
        .collect()
}

pub fn run() -> ExitCode {
    // One tray per sign-in session.
    let Some(_one) = dv_win::tray::single_instance(r"Local\DiskVanguardTray") else { return ExitCode::SUCCESS };
    let tray = match Tray::new("Disk Vanguard", &icon::render(16, Level::NoData, None), 16) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("cannot add the notification-area icon: {e}");
            return ExitCode::from(1);
        }
    };
    let _ = tray.set_timer((crate::REFRESH_SECONDS * 1000) as u32);
    let mut st = State { tray, notifier: Notifier::default(), icon: (Level::NoData, None, 16), tip: String::new() };
    st.refresh();
    loop {
        match st.tray.next_event() {
            Event::Timer => {
                st.refresh();
            }
            Event::TaskbarCreated => {
                // Explorer restarted, perhaps at a new display scale: draw the icon again.
                st.icon.2 = 0;
                st.refresh();
            }
            Event::Menu { x, y } => {
                let view = st.refresh();
                let chosen = st.tray.popup_menu(&entries(crate::menu(&view, autostart::enabled())), x, y);
                match chosen.map(crate::act) {
                    Some(Outcome::Exit) => break,
                    Some(Outcome::Failed(e)) => {
                        let _ = st.tray.notify("Disk Vanguard", &e, Severity::Error);
                    }
                    _ => {}
                }
            }
            Event::Quit => break,
        }
    }
    ExitCode::SUCCESS
}
