//! The Windows tray: `dv_win::tray` (Shell_NotifyIconW, a popup menu, balloon notifications shown as toasts).

use std::process::ExitCode;

use dv_win::tray::{Event, MenuEntry, Severity, Tray};

use crate::model::{Level, Notifier, Outbox, View};
use crate::{autostart, icon, Item, Outcome};

/// Windows tooltips hold 127 characters.
const TIP_MAX: usize = 127;

struct State {
    tray: Tray,
    notifier: Notifier,
    outbox: Outbox,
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
        self.outbox.extend(snapshot.and_then(|s| self.notifier.check(&s, crate::now_s())));
        // Fails while Explorer restarts; what is left is shown at the next refresh.
        let _ = self.outbox.deliver(|note| {
            let severity = if note.level == Level::Problem { Severity::Error } else { Severity::Warning };
            self.tray.notify(&note.title, &note.body, severity)
        });
        view
    }
}

/// `&` marks a keyboard shortcut in Windows menus, so one in a drive's name is doubled.
fn plain(label: &str) -> String {
    label.replace('&', "&&")
}

fn entries(items: Vec<Item>) -> Vec<MenuEntry> {
    items
        .into_iter()
        .map(|i| match i {
            Item::Action(id, label) => MenuEntry::Item { id, label: label.into(), enabled: true, checked: false },
            Item::Info(id, label) => MenuEntry::Item { id, label: plain(&label), enabled: false, checked: false },
            Item::Check(id, label, on) => MenuEntry::Item { id, label: label.into(), enabled: true, checked: on },
            Item::Separator => MenuEntry::Separator,
        })
        .collect()
}

pub fn run(at_login: bool) -> ExitCode {
    // One tray per sign-in session.
    let Some(_one) = dv_win::tray::single_instance(r"Local\DiskVanguardTray") else { return ExitCode::SUCCESS };
    // Adding the icon fails while the taskbar is not ready.
    let tray = match crate::retry_at_login(at_login, || Tray::new("Disk Vanguard", &icon::render(16, Level::NoData, None), 16)) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("cannot add the notification-area icon: {e}");
            return ExitCode::from(1);
        }
    };
    let _ = tray.set_timer((crate::REFRESH_SECONDS * 1000) as u32);
    let mut st = State { tray, notifier: Notifier::default(), outbox: Outbox::default(), icon: (Level::NoData, None, 16), tip: String::new() };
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
                match chosen.map(|id| crate::act(id, |_| {})) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_names_are_not_read_as_menu_shortcuts() {
        let e = entries(vec![Item::Info(crate::LINE, "Disk 0 A&B".into())]);
        assert!(matches!(&e[0], MenuEntry::Item { label, enabled: false, .. } if label == "Disk 0 A&&B"));
    }
}
