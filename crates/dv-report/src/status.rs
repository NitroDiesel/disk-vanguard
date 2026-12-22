//! The background monitor's status snapshot: `status.json` in [`crate::data_dir`]. `dvg watch` rewrites it at the end
//! of every cycle; the tray agent (`diskvanguard-tray`) reads it and never touches drives itself.
//!
//! The file is replaced atomically (written next to it, then renamed), so a reader sees either the old or the new
//! snapshot, never half of one. It is readable by every user: the monitor runs as SYSTEM or root, the tray as the
//! signed-in user.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// File name inside the data directory.
pub const FILE: &str = "status.json";
/// Format version written into every snapshot. Readers ignore fields they do not know, so additions keep it.
pub const VERSION: u32 = 1;

/// One monitor cycle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub version: u32,
    /// When the cycle started, Unix seconds.
    pub time_s: u64,
    /// Seconds between cycles; a snapshot older than about three of these means the monitor stopped.
    pub interval_s: u64,
    pub drives: Vec<DriveStatus>,
}

/// One drive in a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DriveStatus {
    pub index: u32,
    pub model: String,
    /// Opaque comparison key. Older v1 monitors wrote the actual serial here.
    pub serial: String,
    #[serde(default)]
    pub health: Option<u8>,
    /// Overall verdict from the health score.
    #[serde(default)]
    pub condition: Condition,
    #[serde(default)]
    pub temp_c: Option<i16>,
    #[serde(default)]
    pub temp_state: TempWord,
    #[serde(default)]
    pub problems: u32,
    /// What got worse since the previous cycle (`notify::changes`); empty when nothing did.
    #[serde(default)]
    pub events: Vec<String>,
    /// The disk was asleep and left alone. Everything else is from the last check that found it awake.
    #[serde(default)]
    pub asleep: bool,
    /// `dv_detect::Detected::slot`: how a restarted monitor recognises a disk that is asleep. 0 in older snapshots.
    #[serde(default)]
    pub slot: u64,
}

/// Health verdict, as `dv_core::Status` plus "unknown" for drives without health data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Condition {
    Good,
    Warning,
    Critical,
    #[default]
    Unknown,
}

/// Temperature against the drive's limits, as `dv_core::TempState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TempWord {
    #[default]
    Unknown,
    Normal,
    Warning,
    Critical,
}

impl From<Option<dv_core::Status>> for Condition {
    fn from(s: Option<dv_core::Status>) -> Self {
        match s {
            Some(dv_core::Status::Good) => Self::Good,
            Some(dv_core::Status::Warning) => Self::Warning,
            Some(dv_core::Status::Critical) => Self::Critical,
            None => Self::Unknown,
        }
    }
}

impl From<dv_core::TempState> for TempWord {
    fn from(s: dv_core::TempState) -> Self {
        match s {
            dv_core::TempState::Unknown => Self::Unknown,
            dv_core::TempState::Normal => Self::Normal,
            dv_core::TempState::Warning => Self::Warning,
            dv_core::TempState::Critical => Self::Critical,
        }
    }
}

impl Snapshot {
    /// `true` when the monitor has missed about three cycles: older than 3 × interval + 60 s.
    pub fn is_stale(&self, now_s: u64) -> bool {
        now_s > self.time_s.saturating_add(self.interval_s.saturating_mul(3)).saturating_add(60)
    }
}

/// Writes `s` to `dir/status.json` atomically. On Unix the file is made world-readable (0644).
pub fn write_status(dir: &Path, s: &Snapshot) -> io::Result<()> {
    let json = serde_json::to_vec_pretty(s).map_err(io::Error::other)?;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let tmp = dir.join(format!("{FILE}.{}.{}.tmp", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
    let mut options = std::fs::OpenOptions::new();
    #[cfg(windows)]
    let shared = dv_detect::elevated() && std::env::var_os("DVG_DATA").is_none() && dir == crate::data_dir();
    #[cfg(windows)]
    if shared {
        use std::os::windows::fs::OpenOptionsExt;
        options.access_mode(0x4000_0000 | 0x0004_0000); // GENERIC_WRITE | WRITE_DAC
    }
    let mut file = options.write(true).create_new(true).open(&tmp)?;
    let result = (|| {
        file.write_all(&json)?;
        #[cfg(windows)]
        if shared {
            dv_win::snapshot::share_with_tray(&file)?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o644))?;
        }
        drop(file);
        std::fs::rename(&tmp, dir.join(FILE))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

/// Reads a snapshot written by [`write_status`].
pub fn read_status(path: &Path) -> io::Result<Snapshot> {
    use std::io::Read;
    const LIMIT: u64 = 8 << 20;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "oversized monitor snapshot"));
    }
    let snapshot: Snapshot = serde_json::from_slice(&bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if snapshot.version != VERSION || snapshot.interval_s == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid monitor snapshot"));
    }
    Ok(snapshot)
}

/// Where a reader looks for the snapshot, most likely first. A normal user on Linux reads the system monitor's
/// [`crate::SYSTEM_DATA_DIR`] first, then their own data directory (a `dvg watch` they run themselves).
pub fn status_candidates() -> Vec<PathBuf> {
    let own = crate::data_dir().join(FILE);
    let mut v = Vec::new();
    if cfg!(target_os = "linux") && std::env::var_os("DVG_DATA").is_none() {
        v.push(Path::new(crate::SYSTEM_DATA_DIR).join(FILE));
    }
    if !v.contains(&own) {
        v.push(own);
    }
    v
}

/// The newest readable snapshot among [`status_candidates`].
pub fn read_newest() -> Option<Snapshot> {
    status_candidates().iter().filter_map(|p| read_status(p).ok()).max_by_key(|s| s.time_s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Snapshot {
        Snapshot {
            version: VERSION,
            time_s: 1_800_000_000,
            interval_s: 600,
            drives: vec![
                DriveStatus {
                    index: 0,
                    model: "Example NVMe \"Pro\"".into(),
                    serial: "FAKE-SN-0001".into(),
                    health: Some(97),
                    condition: Condition::Good,
                    temp_c: Some(41),
                    temp_state: TempWord::Normal,
                    problems: 0,
                    events: vec![],
                    asleep: true,
                    slot: u64::MAX,
                },
                DriveStatus {
                    index: 1,
                    model: "Example HDD".into(),
                    serial: "FAKE-SN-0002".into(),
                    health: None,
                    condition: Condition::Unknown,
                    temp_c: None,
                    temp_state: TempWord::Unknown,
                    problems: 3,
                    events: vec!["problem counter rose 1 -> 3".into()],
                    asleep: false,
                    slot: 0,
                },
            ],
        }
    }

    #[test]
    fn round_trips_through_a_file() {
        let dir = std::env::temp_dir().join(format!("dv-status-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = sample();
        write_status(&dir, &s).unwrap();
        write_status(&dir, &s).unwrap(); // replacing an existing file works too
        assert_eq!(read_status(&dir.join(FILE)).unwrap(), s);
        assert!(!dir.join(format!("{FILE}.tmp")).exists());
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(text.contains("\"condition\": \"good\"") && text.contains("\"temp_state\": \"unknown\""), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tolerates_missing_and_unknown_fields() {
        let s: Snapshot = serde_json::from_str(
            r#"{"version":1,"time_s":5,"interval_s":60,"future":true,"drives":[{"index":2,"model":"M","serial":"S","extra":1}]}"#,
        )
        .unwrap();
        assert_eq!(s.drives[0].condition, Condition::Unknown);
        assert_eq!(s.drives[0].temp_state, TempWord::Unknown);
        assert!(s.drives[0].events.is_empty());
        assert_eq!((s.drives[0].asleep, s.drives[0].slot), (false, 0), "written by a version that reads every disk");
    }

    #[test]
    fn staleness() {
        let s = sample();
        assert!(!s.is_stale(s.time_s));
        assert!(!s.is_stale(s.time_s + 3 * 600 + 60));
        assert!(s.is_stale(s.time_s + 3 * 600 + 61));
        // A clock that went backwards is not "stale".
        assert!(!s.is_stale(0));
    }

    #[cfg(unix)]
    #[test]
    fn file_is_world_readable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("dv-status-perm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        write_status(&dir, &sample()).unwrap();
        assert_eq!(std::fs::metadata(dir.join(FILE)).unwrap().permissions().mode() & 0o777, 0o644);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
