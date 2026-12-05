//! The Linux tray: a StatusNotifierItem (KDE Plasma, Xfce, Cinnamon, MATE, LXQt, and GNOME with the AppIndicator
//! extension) through `ksni`, and desktop notifications through `org.freedesktop.Notifications`. Both speak D-Bus in
//! pure Rust (zbus); there is no C library underneath.

use std::collections::HashMap;
use std::process::ExitCode;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;

use ksni::blocking::TrayMethods as _;
use zbus::blocking::Connection;
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::zvariant::Value;

use crate::model::{Level, Notifier, View};
use crate::{autostart, icon, Item, Outcome};

/// Owning this session-bus name keeps a second copy from starting.
const BUS_NAME: &str = "org.diskvanguard.Tray";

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
        let msg = match crate::act(id) {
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
        ksni::ToolTip { title: "Disk Vanguard".into(), description: self.view.lines.join("\n"), ..Default::default() }
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::{CheckmarkItem, StandardItem};
        crate::menu(&self.view, self.autostart)
            .into_iter()
            .map(|i| match i {
                Item::Action(id, label) => {
                    StandardItem { label: label.into(), activate: Box::new(move |t: &mut Self| t.choose(id)), ..Default::default() }.into()
                }
                Item::Info(_, label) => StandardItem { label, enabled: false, ..Default::default() }.into(),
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

/// `&`, `<` and `>` escaped: notification servers may read the body as markup.
fn plain(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Shows a desktop notification.
fn notify(conn: &Connection, title: &str, body: &str, critical: bool) -> zbus::Result<()> {
    let mut hints: HashMap<&str, Value> = HashMap::new();
    hints.insert("urgency", Value::U8(if critical { 2 } else { 1 }));
    hints.insert("desktop-entry", Value::from("diskvanguard"));
    let actions: Vec<&str> = Vec::new();
    conn.call_method(
        Some("org.freedesktop.Notifications"),
        "/org/freedesktop/Notifications",
        Some("org.freedesktop.Notifications"),
        "Notify",
        &("Disk Vanguard", 0u32, "diskvanguard", title, plain(body), actions, hints, -1i32),
    )?;
    Ok(())
}

pub fn run() -> ExitCode {
    let conn = match Connection::session() {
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
    let (_, view) = crate::current();
    let handle = match (Sni { view, autostart: autostart::enabled(), tx }).spawn() {
        Ok(h) => h,
        Err(e) => {
            eprintln!("cannot show a tray icon: {e}. The desktop needs StatusNotifierItem support (on GNOME, the AppIndicator extension).");
            return ExitCode::from(1);
        }
    };
    let mut notifier = Notifier::default();
    loop {
        let (snapshot, view) = crate::current();
        if let Some(note) = snapshot.and_then(|s| notifier.check(&s, crate::now_s()))
            && let Err(e) = notify(&conn, &note.title, &note.body, note.level == Level::Problem)
        {
            eprintln!("notification: {e}");
        }
        if handle.update(|t| t.view = view).is_none() {
            break;
        }
        match rx.recv_timeout(Duration::from_secs(crate::REFRESH_SECONDS)) {
            Ok(Msg::Refresh) | Err(RecvTimeoutError::Timeout) => {}
            Ok(Msg::Failed(e)) => {
                let _ = notify(&conn, "Disk Vanguard", &e, true);
            }
            Ok(Msg::Exit) | Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    handle.shutdown().wait();
    ExitCode::SUCCESS
}
