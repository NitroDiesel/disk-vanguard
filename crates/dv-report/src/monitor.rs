//! Settings of the background monitor that can change while it runs: `monitor.txt` in [`crate::data_dir`], one
//! `name=value` per line. `dvg service install` and the desktop app write it; the monitor reads it before every check,
//! so a change needs neither a restart nor a reinstall.

use std::io;
use std::path::{Path, PathBuf};

const SLEEPING_DISKS: &str = "sleeping-disks";

/// What the monitor does with a hard disk that is asleep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SleepingDisks {
    /// Leaves it asleep and reads it once something else has woken it.
    #[default]
    Leave,
    /// Reads it on every check, which can spin it up.
    Read,
}

impl SleepingDisks {
    /// The word used on the command line and in the file.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "leave" => Some(Self::Leave),
            "read" => Some(Self::Read),
            _ => None,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::Leave => "leave",
            Self::Read => "read",
        }
    }

    /// The saved choice. [`SleepingDisks::Leave`] when nothing was chosen, which includes monitors installed by
    /// versions without this setting.
    pub fn load() -> Self {
        Self::load_from(&path())
    }

    fn load_from(path: &Path) -> Self {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        text.lines().filter_map(|l| l.split_once('=')).filter(|(k, _)| k.trim() == SLEEPING_DISKS).find_map(|(_, v)| Self::parse(v.trim())).unwrap_or_default()
    }

    pub fn save(self) -> io::Result<()> {
        std::fs::create_dir_all(crate::data_dir())?;
        self.save_to(&path())
    }

    fn save_to(self, path: &Path) -> io::Result<()> {
        crate::write_private(path, &format!("# Disk Vanguard background monitor: \"leave\" sleeping hard disks alone, or \"read\" them, which spins them up\n{SLEEPING_DISKS}={}\n", self.word()))
    }
}

fn path() -> PathBuf {
    crate::data_dir().join("monitor.txt")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleeping_disks_are_left_alone_unless_the_user_chose_otherwise() {
        let dir = std::env::temp_dir().join(format!("dv-monitor-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("monitor.txt");
        assert_eq!(SleepingDisks::load_from(&file), SleepingDisks::Leave, "no file: a monitor installed by an older version");
        for text in ["", "sleeping-disks=\n", "sleeping-disks=maybe\n", "something-else=read\n", "\u{0}\u{1}"] {
            std::fs::write(&file, text).unwrap();
            assert_eq!(SleepingDisks::load_from(&file), SleepingDisks::Leave, "{text:?}");
        }
        for choice in [SleepingDisks::Read, SleepingDisks::Leave] {
            choice.save_to(&file).unwrap();
            assert_eq!(SleepingDisks::load_from(&file), choice);
            assert_eq!(SleepingDisks::parse(choice.word()), Some(choice));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
