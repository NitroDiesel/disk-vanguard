//! Per-model drive knowledge from an installed smartmontools drive database (`drivedb.h`, plus the user's
//! `smart_drivedb.h` / `drivedb-add.h` additions). The database is not shipped with Disk Vanguard: it is read at
//! detection time when smartmontools is installed, applied to the drives found, and dropped again, so it costs no
//! memory afterwards.
//!
//! The file is a C array of entries `{ "family", "model regex", "firmware regex", "warning", "presets" }`. Only
//! the parts needed here are parsed: string literals (with adjacent-literal concatenation and escapes), comments and
//! braces. Model and firmware patterns are POSIX extended regular expressions that must match the whole string.

use std::path::{Path, PathBuf};

use dv_core::model::DbInfo;
use dv_core::PowerOnUnit;

/// One string per attribute id.
type PerId = Vec<(u8, String)>;

/// One database entry, as written in the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub family: String,
    pub model: String,
    pub firmware: String,
    pub warning: String,
    pub presets: String,
}

/// What the database says about one drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub info: DbInfo,
    /// Unit of attribute 9 when the entry overrides it (minutes, half-minutes, seconds).
    pub power_on: Option<PowerOnUnit>,
}

#[derive(Debug, Default)]
pub struct DriveDb {
    /// Searched in order: user additions first, then the main database.
    entries: Vec<Entry>,
}

impl DriveDb {
    /// Parses the text of a `drivedb.h`-style file. Entries that are not five strings are skipped.
    pub fn parse(src: &str) -> Self {
        let body = src.find("builtin_knowndrives").map_or(src, |i| &src[i..]);
        Self { entries: entries(body) }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Loads the user additions and the main database from the standard locations (or `DVG_DRIVEDB`, a path to one
    /// file). `None` when no database is installed.
    pub fn load() -> Option<Self> {
        let mut db = Self::default();
        for p in candidates() {
            if let Ok(text) = std::fs::read_to_string(&p) {
                db.entries.extend(Self::parse(&text).entries);
            }
        }
        (!db.entries.is_empty()).then_some(db)
    }

    /// The first entry whose model pattern matches `model` (and whose firmware pattern, if any, matches `firmware`).
    /// The DEFAULT, version and USB-bridge entries are not drive models and are skipped. Patterns are compiled one at
    /// a time and dropped, so a lookup holds at most one compiled pattern.
    pub fn lookup(&self, model: &str, firmware: &str, ssd: bool) -> Option<Match> {
        let (model, firmware) = (model.trim(), firmware.trim());
        let e = self.entries.iter().find(|e| {
            !e.model.is_empty()
                && e.model != "-"
                && e.family != "DEFAULT"
                && !e.family.starts_with("VERSION")
                && !e.family.starts_with("USB:")
                && full_match(&e.model, model)
                && (e.firmware.is_empty() || full_match(&e.firmware, firmware))
        })?;
        let (names, formats, power_on) = presets(&e.presets, ssd);
        Some(Match { info: DbInfo { family: e.family.clone(), warning: e.warning.trim().to_string(), names, formats }, power_on })
    }
}

fn full_match(pattern: &str, text: &str) -> bool {
    regex_lite::Regex::new(&format!("^(?:{pattern})$")).is_ok_and(|r| r.is_match(text))
}

/// Database files in precedence order: `DVG_DRIVEDB` alone when set; otherwise the user additions, then the main
/// database (the updated copy from `update-smart-drivedb` before the packaged one).
fn candidates() -> Vec<PathBuf> {
    if let Some(p) = std::env::var_os("DVG_DRIVEDB") {
        return vec![PathBuf::from(p)];
    }
    let mut v: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some(c) = crate::Compat::locate()
            && let Some(d) = c.exe.parent()
        {
            dirs.push(d.to_path_buf());
        }
        for base in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(b) = std::env::var_os(base) {
                dirs.push(Path::new(&b).join("smartmontools").join("bin"));
            }
        }
        for d in &dirs {
            v.push(d.join("drivedb-add.h"));
        }
        for d in &dirs {
            v.push(d.join("drivedb.h"));
        }
    } else {
        v.extend(
            [
                "/etc/smart_drivedb.h",
                "/usr/local/etc/smart_drivedb.h",
                "/var/lib/smartmontools/drivedb/drivedb.h",
                "/usr/local/var/lib/smartmontools/drivedb/drivedb.h",
                "/usr/share/smartmontools/drivedb.h",
                "/usr/local/share/smartmontools/drivedb.h",
                "/opt/homebrew/share/smartmontools/drivedb.h",
            ]
            .map(PathBuf::from),
        );
    }
    // The packaged and updated copies are the same database; keep only the first main file that exists.
    let mut main_seen = false;
    v.retain(|p| {
        let main = p.file_name().is_some_and(|n| n == "drivedb.h");
        let keep = p.is_file() && !(main && main_seen);
        main_seen |= main && keep;
        keep
    });
    v
}

/// Attribute names and the power-on unit from an entry's preset string (`-v ID,FORMAT[,NAME[,HDD|SSD]]` options;
/// other options are ignored). A name marked for the other media type is skipped.
/// Raw formats that only say "plain integer" are not kept.
fn presets(s: &str, ssd: bool) -> (PerId, PerId, Option<PowerOnUnit>) {
    let mut names: Vec<(u8, String)> = Vec::new();
    let mut formats: Vec<(u8, String)> = Vec::new();
    let mut unit = None;
    let mut it = s.split_whitespace();
    while let Some(opt) = it.next() {
        if opt != "-v" {
            continue;
        }
        let Some(arg) = it.next() else { break };
        let mut parts = arg.split(',');
        let Some(id) = parts.next().and_then(|i| i.parse::<u8>().ok()) else { continue };
        let (format, alias_name) = legacy_alias(id, parts.next().unwrap_or(""));
        let name = parts.next().or(alias_name);
        match parts.next() {
            Some("HDD") if ssd => continue,
            Some("SSD") if !ssd => continue,
            _ => {}
        }
        if id == 9 {
            unit = match format {
                "min2hour" => Some(PowerOnUnit::Minutes),
                "halfmin2hour" => Some(PowerOnUnit::HalfMinutes),
                "sec2hour" => Some(PowerOnUnit::Seconds),
                f if f.starts_with("raw24") || f.starts_with("msec24hour32") || f == "raw48" => Some(PowerOnUnit::Hours),
                _ => unit,
            };
        }
        let power_on_unit_format = id == 9 && matches!(format, "min2hour" | "halfmin2hour" | "sec2hour");
        if !format.is_empty() && !power_on_unit_format && !matches!(format.trim_end_matches(['+', '-']), "raw48" | "raw56") {
            formats.retain(|(i, _)| *i != id);
            formats.push((id, format.to_string()));
        }
        if let Some(n) = name.filter(|n| !n.is_empty()) {
            let readable = n.replace('_', " ");
            match names.iter_mut().find(|(i, _)| *i == id) {
                Some(slot) => slot.1 = readable,
                None => names.push((id, readable)),
            }
        }
    }
    (names, formats, unit)
}

/// The database's older `-v ID,NAME` shortcuts, as the current format plus the attribute name they imply. Power-on
/// time keeps its usual name: the unit only changes how the hours are counted.
fn legacy_alias(id: u8, format: &str) -> (&str, Option<&'static str>) {
    match (id, format) {
        (9, "minutes") => ("min2hour", None),
        (9, "halfminutes") => ("halfmin2hour", None),
        (9, "seconds") => ("sec2hour", None),
        (9 | 220, "temp") => ("tempminmax", Some("Temperature")),
        (192, "emergencyretractcyclect") => ("raw48", Some("Emergency retract cycle count")),
        (193, "loadunload") => ("raw24/raw24", None),
        (194, "10xCelsius") => ("temp10x", Some("Temperature")),
        (194, "unknown") => ("raw48", Some("Unknown attribute")),
        (197, "increasing") => ("raw48", Some("Total pending sectors")),
        (198, "increasing") => ("raw48", Some("Total offline uncorrectable sectors")),
        (198, "offlinescanuncsectorct") => ("raw48", Some("Offline scan uncorrectable sectors")),
        (200, "writeerrorcount") => ("raw48", Some("Write error count")),
        (201, "detectedtacount") => ("raw48", Some("Detected thermal asperity count")),
        _ => (format, None),
    }
}

/// Splits the array body into entries of five concatenated string literals.
fn entries(src: &str) -> Vec<Entry> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut fields: Vec<String> = Vec::new();
    let mut cur: Option<String> = None;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i += 2;
                continue;
            }
            b'"' => {
                let (s, end) = literal(b, i + 1);
                if depth >= 1 {
                    cur.get_or_insert_with(String::new).push_str(&s);
                }
                i = end;
                continue;
            }
            b'{' => {
                depth += 1;
                if depth == 2 {
                    fields.clear();
                    cur = None;
                }
            }
            b',' if depth == 2 => fields.push(cur.take().unwrap_or_default()),
            b'}' => {
                if depth == 2 {
                    if let Some(c) = cur.take() {
                        fields.push(c);
                    }
                    if fields.len() == 5 {
                        let mut f = std::mem::take(&mut fields).into_iter();
                        let mut next = || f.next().unwrap_or_default();
                        out.push(Entry { family: next(), model: next(), firmware: next(), warning: next(), presets: next() });
                    }
                    fields.clear();
                }
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// Reads a C string literal starting after its opening quote. Returns the text and the index after the closing quote.
fn literal(b: &[u8], mut i: usize) -> (String, usize) {
    let mut s = Vec::new();
    while i < b.len() && b[i] != b'"' {
        if b[i] == b'\\' && i + 1 < b.len() {
            s.push(match b[i + 1] {
                b'n' => b'\n',
                b't' => b'\t',
                c => c,
            });
            i += 2;
        } else {
            s.push(b[i]);
            i += 1;
        }
    }
    (String::from_utf8_lossy(&s).into_owned(), i + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    // A made-up database in the drivedb.h layout (no real entries).
    const DB: &str = r#"
const drive_settings builtin_knowndrives[] = {
  { "VERSION: test", "-", "-", "Version information", "" },
  { "DEFAULT", "-", "-", "Default settings",
    "-v 1,raw48,Raw_Read_Error_Rate "
    "-v 9,raw24(raw8),Power_On_Hours "
  },
  /* block comment with "quotes" and { braces } */
  { "Example Disks 7K", // line comment with "quotes"
    "EXAMPLE HD[0-9]{3}(K|L)A",
    "",
    "",
    "-v 9,minutes "
    "-v 240,raw48,Head_Flying_Hours,HDD "
    "-v 241,raw48,Total_Host_Writes,SSD "
    "-F xerrorlba"
  },
  { "Example Disks with old firmware",
    "EXAMPLE OLD\\.1",
    "FW0[12]",
    "This firmware can lose data; update it.",
    "-v 22,raw48,Helium_Level"
  },
  { "USB: Example bridge; ", "0x1234:0x5678", "", "", "-d sat" },
};
"#;

    #[test]
    fn parses_entries_with_comments_and_concatenation() {
        let db = DriveDb::parse(DB);
        assert_eq!(db.len(), 5);
        assert_eq!(db.entries[2].model, "EXAMPLE HD[0-9]{3}(K|L)A");
        assert_eq!(db.entries[3].model, r"EXAMPLE OLD\.1");
        assert!(db.entries[2].presets.contains("Head_Flying_Hours"));
    }

    #[test]
    fn model_match_names_unit_and_media_qualifier() {
        let db = DriveDb::parse(DB);
        let m = db.lookup("  EXAMPLE HD500KA ", "X1", false).unwrap();
        assert_eq!(m.info.family, "Example Disks 7K");
        assert_eq!(m.power_on, Some(PowerOnUnit::Minutes));
        assert_eq!(m.info.names, vec![(240, "Head Flying Hours".to_string())]);
        // Whole-string match only.
        assert!(db.lookup("EXAMPLE HD500KAX", "", false).is_none());
        assert!(db.lookup("XEXAMPLE HD500KA", "", false).is_none());
    }

    #[test]
    fn firmware_pattern_and_warning() {
        let db = DriveDb::parse(DB);
        let m = db.lookup("EXAMPLE OLD.1", "FW02", false).unwrap();
        assert_eq!(m.info.warning, "This firmware can lose data; update it.");
        assert!(db.lookup("EXAMPLE OLD.1", "FW03", false).is_none());
        assert!(db.lookup("EXAMPLE OLDX1", "FW02", false).is_none());
    }

    #[test]
    fn default_version_and_usb_entries_never_match() {
        let db = DriveDb::parse(DB);
        assert!(db.lookup("-", "-", false).is_none());
        assert!(db.lookup("0x1234:0x5678", "", false).is_none());
    }

    #[test]
    fn garbage_does_not_panic() {
        for s in ["", "{", "}}}}", "\"unterminated", "{{\"a\",\"b\"}}", "/* open", "{ { \"\\", "builtin_knowndrives"] {
            let db = DriveDb::parse(s);
            let _ = db.lookup("X", "Y", true);
        }
    }

    /// Runs against a real database when `DVG_DRIVEDB_TEST` points at one (not shipped): every entry must parse,
    /// nearly every pattern must compile, and well-known models must resolve.
    #[test]
    fn real_database_if_present() {
        let Some(p) = std::env::var_os("DVG_DRIVEDB_TEST") else { return };
        let db = DriveDb::parse(&std::fs::read_to_string(p).unwrap());
        let bad: Vec<&str> = db.entries.iter().filter(|e| e.model != "-" && regex_lite::Regex::new(&e.model).is_err()).map(|e| e.family.as_str()).collect();
        eprintln!("entries {}, patterns that do not compile {}: {:?}", db.len(), bad.len(), bad);
        assert!(db.len() > 500 && bad.len() * 100 < db.len());
        for (model, fw) in [("ST2000DM008-2FR102", "0001"), ("WDC WD10EZEX-08WN4A0", "01.01A01"), ("TOSHIBA DT01ACA100", "MS2OA750"), ("HGST HUS726T4TALA6L4", "VKGNW40H"), ("Samsung SSD 860 EVO 500GB", "RVT04B6Q")] {
            let t0 = std::time::Instant::now();
            let m = db.lookup(model, fw, model.contains("SSD"));
            eprintln!("{model}: {:?} in {:?}", m.as_ref().map(|m| (&m.info.family, m.info.names.len(), m.power_on)), t0.elapsed());
            assert!(m.is_some(), "{model}");
        }
        // Every raw-value format the database uses is decoded (tempminmax is decoded by the built-in reader).
        let mut unknown: Vec<String> = Vec::new();
        for e in &db.entries {
            for ssd in [false, true] {
                for (_, f) in presets(&e.presets, ssd).1 {
                    let known = f == "tempminmax" || dv_core::rawfmt::decode_format(&f, &[1, 2, 3, 4, 5, 6, 7], 100, 90).is_some();
                    if !known && !unknown.contains(&f) {
                        unknown.push(f);
                    }
                }
            }
        }
        assert!(unknown.is_empty(), "formats not decoded: {unknown:?}");
    }

    #[test]
    fn bad_pattern_is_skipped() {
        let db = DriveDb::parse(r#"x[] = { { "Bad", "(", "", "", "" }, { "Good", "GOOD.*", "", "", "" } };"#);
        assert_eq!(db.lookup("GOOD 1", "", true).unwrap().info.family, "Good");
    }
}
