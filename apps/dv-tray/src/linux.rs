//! The Linux tray: a StatusNotifierItem (KDE Plasma, Xfce, Cinnamon, MATE, LXQt, and GNOME with the AppIndicator
//! extension) through `ksni`, and desktop notifications through `org.freedesktop.Notifications`. Both speak D-Bus in
//! pure Rust (zbus); there is no C library underneath.

use std::collections::HashMap;
use std::process::ExitCode;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;

use ksni::blocking::TrayMethods as _;
use zbus::blocking::{connection, Connection, MessageIterator};
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::zvariant::Value;

use crate::model::{Level, Note, Notifier, Outbox, View};
use crate::{autostart, icon, Item, Outcome};

/// Owning this session-bus name keeps a second copy from starting.
const BUS_NAME: &str = "org.diskvanguard.Tray";

/// How long to wait for a reply, so that a notification service that hangs does not freeze the icon and its menu.
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);

enum Msg {
    Refresh,
    Failed(String),
    Exit,
}

struct Sni {
    view: View,
    autostart: bool,
    tx: Sender<Msg>,
}

impl Sni {
    fn choose(&mut self, id: u32) {
        let tx = self.tx.clone();
        let later = move |e| {
            let _ = tx.send(Msg::Failed(e));
        };
        let msg = match crate::act(id, later) {
            Outcome::Continue => Msg::Refresh,
            Outcome::Exit => Msg::Exit,
            Outcome::Failed(e) => Msg::Failed(e),
        };
        self.autostart = autostart::enabled();
        let _ = self.tx.send(msg);
    }
}

/// RGBA to the ARGB32 (network byte order) pixmaps the StatusNotifierItem spec uses.
fn pixmap(size: u32, level: Level, temp: Option<i16>) -> ksni::Icon {
    let data = icon::render(size, level, temp).as_chunks::<4>().0.iter().flat_map(|p| [p[3], p[0], p[1], p[2]]).collect();
    ksni::Icon { width: size as i32, height: size as i32, data }
}

impl ksni::Tray for Sni {
    fn id(&self) -> String {
        "diskvanguard-tray".into()
    }

    fn title(&self) -> String {
        "Disk Vanguard".into()
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::Hardware
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        // The host picks the size closest to what it draws.
        [16, 20, 24, 32, 48].into_iter().map(|s| pixmap(s, self.view.level, self.view.temp)).collect()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip { title: "Disk Vanguard".into(), description: escape(&self.view.lines.join("\n")), ..Default::default() }
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::{CheckmarkItem, StandardItem};
        crate::menu(&self.view, self.autostart)
            .into_iter()
            .map(|i| match i {
                Item::Action(id, label) => {
                    StandardItem { label: label.into(), activate: Box::new(move |t: &mut Self| t.choose(id)), ..Default::default() }.into()
                }
                Item::Info(_, label) => StandardItem { label: menu_label(&label), enabled: false, ..Default::default() }.into(),
                Item::Check(id, label, on) => CheckmarkItem {
                    label: label.into(),
                    checked: on,
                    activate: Box::new(move |t: &mut Self| t.choose(id)),
                    ..Default::default()
                }
                .into(),
                Item::Separator => ksni::MenuItem::Separator,
            })
            .collect()
    }
}

/// `&`, `<` and `>` escaped, for text that is read as markup.
fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// `_` marks a keyboard shortcut in D-Bus menus, so one in a drive's name is doubled.
fn menu_label(s: &str) -> String {
    s.replace('_', "__")
}

/// The desktop's notification service: its bus name, which is also its interface, and its object.
const SERVICE: &str = "org.freedesktop.Notifications";
const SERVICE_PATH: &str = "/org/freedesktop/Notifications";

/// Shows a desktop notification.
fn notify(conn: &Connection, note: &Note) -> zbus::Result<()> {
    // Services without markup show escapes as they are, and nearly every alert contains "->".
    let can = conn.call_method(Some(SERVICE), SERVICE_PATH, Some(SERVICE), "GetCapabilities", &())?.body().deserialize::<Vec<String>>()?;
    let markup = can.iter().any(|c| c == "body-markup");
    let body = if markup { escape(&note.body) } else { note.body.clone() };
    let mut hints: HashMap<&str, Value> = HashMap::new();
    hints.insert("urgency", Value::U8(if note.level == Level::Problem { 2 } else { 1 }));
    hints.insert("desktop-entry", Value::from("diskvanguard"));
    let actions: Vec<&str> = Vec::new();
    let args = ("Disk Vanguard", 0u32, "diskvanguard", note.title.as_str(), body, actions, hints, -1i32);
    match conn.call_method(Some(SERVICE), SERVICE_PATH, Some(SERVICE), "Notify", &args) {
        // It was sent, and may well be on screen: showing it again would repeat it every few seconds.
        Err(e) if timed_out(&e) => Ok(()),
        r => r.map(drop),
    }
}

fn timed_out(e: &zbus::Error) -> bool {
    matches!(e, zbus::Error::InputOutput(e) if e.kind() == std::io::ErrorKind::TimedOut)
}

/// A message of the tray itself.
fn problem(text: String) -> Note {
    Note { title: "Disk Vanguard".into(), body: text, level: Level::Problem }
}

/// Shows the icon until the user exits. `at_login`: the desktop's tray may not be up yet, so wait for it instead of
/// giving up.
pub fn run(at_login: bool) -> ExitCode {
    let conn = match connection::Builder::session().and_then(|b| b.method_timeout(REPLY_TIMEOUT).build()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("no D-Bus session bus: {e}");
            return ExitCode::from(1);
        }
    };
    match conn.request_name_with_flags(BUS_NAME, RequestNameFlags::DoNotQueue.into()) {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {}
        // Another copy is running.
        Ok(_) | Err(zbus::Error::NameTaken) => return ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("D-Bus: {e}");
            return ExitCode::from(1);
        }
    }
    let (tx, rx) = mpsc::channel();
    // The session bus goes away when the user signs out. Nothing else ends the tray then, as it has no window. It exits
    // from here because the main thread may be waiting for an answer that no longer comes; there is nothing to clean up.
    let bus = MessageIterator::from(&conn);
    std::thread::spawn(move || {
        bus.take_while(Result::is_ok).for_each(drop);
        std::process::exit(0)
    });
    let shown = crate::retry_at_login(at_login, || {
        Sni { view: crate::current().1, autostart: autostart::enabled(), tx: tx.clone() }.assume_sni_available(at_login).spawn()
    });
    let handle = match shown {
        Ok(h) => h,
        Err(e) => {
            let text = format!("Cannot show a tray icon: {e}. The desktop needs StatusNotifierItem support (on GNOME, the AppIndicator extension).");
            eprintln!("{text}");
            // Started from a menu, there is no terminal to read that in.
            let _ = notify(&conn, &problem(text));
            return ExitCode::from(1);
        }
    };
    let mut notifier = Notifier::default();
    let mut outbox = Outbox::default();
    let mut reported = false;
    loop {
        let (snapshot, view) = crate::current();
        if handle.update(|t| t.view = view).is_none() {
            break;
        }
        outbox.extend(snapshot.and_then(|s| notifier.check(&s, crate::now_s())));
        match outbox.deliver(|note| notify(&conn, note)) {
            Ok(()) => reported = false,
            // Tried again at every refresh; one line in the log is enough.
            Err(e) if !reported => {
                eprintln!("notification: {e}");
                reported = true;
            }
            Err(_) => {}
        }
        match rx.recv_timeout(Duration::from_secs(crate::REFRESH_SECONDS)) {
            Ok(Msg::Refresh) | Err(RecvTimeoutError::Timeout) => {}
            Ok(Msg::Failed(e)) => outbox.extend([problem(e)]),
            Ok(Msg::Exit) | Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    handle.shutdown().wait();
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_names_are_shown_as_they_are() {
        assert_eq!(menu_label("Disk 0 WDC_WD40: 62% · 38 °C"), "Disk 0 WDC__WD40: 62% · 38 °C");
        assert_eq!(escape("A&B <x>: 90% -> 80%"), "A&amp;B &lt;x&gt;: 90% -&gt; 80%");
    }

    #[test]
    fn only_a_missing_reply_counts_as_sent() {
        let io = |k: std::io::ErrorKind| zbus::Error::from(std::io::Error::from(k));
        assert!(timed_out(&io(std::io::ErrorKind::TimedOut)));
        assert!(!timed_out(&io(std::io::ErrorKind::BrokenPipe)));
    }
}
