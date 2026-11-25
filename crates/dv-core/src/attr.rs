//! ATA SMART attribute naming from public knowledge (ACS-4 annex, smartmontools-style conventions), plus a
//! data-driven vendor override hook. No vendor tables ship here: callers pass their own [`NameOverride`] slice.

/// Name used when nothing is known about an id.
pub const UNKNOWN_NAME: &str = "Vendor-specific";

/// Generic, vendor-neutral attribute name. `None` if the id has no commonly agreed meaning.
pub fn generic_name(id: u8) -> Option<&'static str> {
    Some(match id {
        1 => "Raw Read Error Rate",
        2 => "Throughput Performance",
        3 => "Spin-Up Time",
        4 => "Start/Stop Count",
        5 => "Reallocated Sectors Count",
        6 => "Read Channel Margin",
        7 => "Seek Error Rate",
        8 => "Seek Time Performance",
        9 => "Power-On Hours",
        10 => "Spin Retry Count",
        11 => "Calibration Retry Count",
        12 => "Power Cycle Count",
        13 => "Soft Read Error Rate",
        22 => "Current Helium Level",
        170 => "Available Reserved Space",
        171 => "Program Fail Count",
        172 => "Erase Fail Count",
        173 => "Wear Leveling Count",
        174 => "Unexpected Power Loss Count",
        175 => "Program Fail Count (Chip)",
        176 => "Erase Fail Count (Chip)",
        177 => "Wear Leveling Count",
        178 => "Used Reserved Block Count (Chip)",
        179 => "Used Reserved Block Count (Total)",
        180 => "Unused Reserved Block Count",
        181 => "Program Fail Count",
        182 => "Erase Fail Count",
        183 => "Runtime Bad Block Count",
        184 => "End-to-End Error",
        185 => "Head Stability",
        186 => "Induced Op-Vibration Detection",
        187 => "Reported Uncorrectable Errors",
        188 => "Command Timeout",
        189 => "High Fly Writes",
        190 => "Airflow Temperature",
        191 => "G-Sense Error Rate",
        192 => "Power-Off Retract Count",
        193 => "Load Cycle Count",
        194 => "Temperature",
        195 => "Hardware ECC Recovered",
        196 => "Reallocation Event Count",
        197 => "Current Pending Sector Count",
        198 => "Offline Uncorrectable Sector Count",
        199 => "UltraDMA CRC Error Count",
        200 => "Write Error Rate",
        201 => "Soft Read Error Rate",
        202 => "Data Address Mark Errors",
        203 => "Run Out Cancel",
        204 => "Soft ECC Correction",
        205 => "Thermal Asperity Rate",
        206 => "Flying Height",
        207 => "Spin High Current",
        208 => "Spin Buzz",
        209 => "Offline Seek Performance",
        220 => "Disk Shift",
        221 => "G-Sense Error Rate",
        222 => "Loaded Hours",
        223 => "Load/Unload Retry Count",
        224 => "Load Friction",
        225 => "Load/Unload Cycle Count",
        226 => "Load-in Time",
        227 => "Torque Amplification Count",
        228 => "Power-Off Retract Cycle",
        230 => "Drive Life Protection Status",
        231 => "SSD Life Left",
        232 => "Endurance Remaining",
        233 => "Media Wearout Indicator",
        234 => "Average Erase Count",
        235 => "Good Block Count",
        240 => "Head Flying Hours",
        241 => "Total LBAs Written",
        242 => "Total LBAs Read",
        243 => "Total LBAs Written Expanded",
        244 => "Total LBAs Read Expanded",
        250 => "Read Error Retry Rate",
        254 => "Free Fall Event Count",
        _ => return None,
    })
}

/// One vendor naming rule: when the lower-cased model contains `model_contains` (ASCII case-insensitive) attribute
/// `id` is called `name`. Earlier entries win.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NameOverride<'a> {
    pub model_contains: &'a str,
    pub id: u8,
    pub name: &'a str,
}

/// Name of attribute `id` for a drive `model`, applying `overrides` first and the generic table second.
pub fn attribute_name<'a>(overrides: &'a [NameOverride<'a>], model: &str, id: u8) -> &'a str {
    for o in overrides {
        if o.id == id && contains_ignore_case(model, o.model_contains) {
            return o.name;
        }
    }
    generic_name(id).unwrap_or(UNKNOWN_NAME)
}

/// A vendor attribute set: SSD controllers reuse ids with their own meanings (e.g. Samsung 177 "Wear Leveling
/// Count", Crucial 202 "Percentage Lifetime Used").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Family {
    pub name: &'static str,
    table: &'static [(u8, &'static str)],
}

impl Family {
    /// This family's name for `id`, if it defines one.
    pub fn name_of(&self, id: u8) -> Option<&'static str> {
        self.table.iter().find(|(i, _)| *i == id).map(|(_, n)| *n)
    }
}

const fn fam(name: &'static str, table: &'static [(u8, &'static str)]) -> Family {
    Family { name, table }
}

fn starts_ignore_case(h: &str, n: &str) -> bool {
    h.len() >= n.len() && h.as_bytes()[..n.len()].eq_ignore_ascii_case(n.as_bytes())
}

/// The vendor attribute set for an SSD `model`, from model-string rules (after CrystalDiskInfo's detection, MIT).
/// `ssd` must be true for vendors that also make hard disks (Samsung, Toshiba, WD, Seagate).
pub fn ssd_family(model: &str, ssd: bool) -> Option<Family> {
    use crate::vendor_names as v;
    let m = model.trim();
    let has = |n: &str| contains_ignore_case(m, n);
    let starts = |n: &str| starts_ignore_case(m, n);
    let any = |ns: &[&str]| ns.iter().any(|n| has(n));
    let any_start = |ns: &[&str]| ns.iter().any(|n| starts(n));
    Some(if has("KINGSTON") {
        if has("SA400") {
            fam("Kingston A400", v::KINGSTON_SA400)
        } else if has("KC600") {
            fam("Kingston KC600", v::KINGSTON_KC600)
        } else if has("DC500") {
            fam("Kingston DC500", v::KINGSTON_DC500)
        } else if any(&["SUV400", "SUV500"]) {
            fam("Kingston UV400/UV500", v::KINGSTON_SUV)
        } else {
            fam("Kingston", v::KINGSTON)
        }
    } else if ssd && any(&["SAMSUNG", "MZ-"]) || any_start(&["MZ7"]) {
        fam("Samsung", v::SAMSUNG)
    } else if has("INTEL SSDSCKHB") {
        fam("Intel DC", v::INTEL_DC)
    } else if any(&["INTEL", "SOLIDIGM"]) {
        fam("Intel / Solidigm", v::INTEL)
    } else if any_start(&["CRUCIAL", "MICRON", "MTFD", "M4-", "M5-", "M6-", "C300", "C400", "M500", "M550", "M600"])
        || (starts("CT") && has("SSD"))
    {
        fam("Crucial / Micron", v::MICRON)
    } else if any(&["SANDISK", "SD ULTRA", "SDLF1"]) {
        fam("SanDisk", v::SAN_DISK)
    } else if any_start(&["PLEXTOR", "LITEON", "CV6-CQ"]) {
        fam("Plextor / Lite-On", v::PLEXTOR)
    } else if starts("RADEON R7") || (starts("OCZ") && any(&["VECTOR", "VERTEX 4", "VERTEX4", "VERTEX 46", "ARC", "TRION"])) {
        fam("OCZ (Barefoot / Toshiba)", v::OCZ_VECTOR)
    } else if starts("OCZ") {
        fam("OCZ", v::OCZ)
    } else if starts("CORSAIR") {
        fam("Corsair", v::CORSAIR)
    } else if has("KIOXIA") {
        fam("Kioxia", v::KIOXIA)
    } else if ssd && has("TOSHIBA") {
        fam("Toshiba", v::TOSHIBA)
    } else if has("SK HYNIX") || any_start(&["HFS", "SHG"]) {
        fam("SK hynix", v::SKHYNIX)
    } else if ssd && any_start(&["WDC ", "WD "]) {
        fam("Western Digital", v::WDC)
    } else if ssd && (starts("SEAGATE") || (starts("ST") && !starts("STT")) || starts("ZA")) {
        if has("IRONWOLF") {
            fam("Seagate IronWolf", v::SEAGATE_IRON_WOLF)
        } else if has("BARRACUDA") {
            fam("Seagate BarraCuda", v::SEAGATE_BARRA_CUDA)
        } else {
            fam("Seagate", v::SEAGATE)
        }
    } else if any_start(&["APACER", "ZADAK"]) {
        fam("Apacer", v::APACER)
    } else if has("ZHITAI") {
        fam("YMTC (ZhiTai)", v::YMTC)
    } else if starts("SCY") {
        fam("SCY", v::SCY)
    } else if starts("RECADATA") {
        fam("Recadata", v::RECADATA)
    } else if has("CVC-") {
        fam("Silicon Motion", v::SILICON_MOTION_CVC)
    } else if starts("MTRON") {
        fam("Mtron", v::MTRON)
    } else if has("SANDFORCE") {
        fam("SandForce", v::SAND_FORCE)
    } else {
        return None;
    })
}

/// Best name for attribute `id` of drive `model`: the vendor family's name, then the common SSD meaning (for SSDs),
/// then the generic table.
pub fn attribute_name_for(model: &str, ssd: bool, id: u8) -> &'static str {
    if let Some(n) = ssd_family(model, ssd).and_then(|f| f.name_of(id)) {
        return n;
    }
    if ssd && let Some(n) = fam("SSD", crate::vendor_names::SSD).name_of(id) {
        return n;
    }
    generic_name(id).unwrap_or(UNKNOWN_NAME)
}

/// ASCII case-insensitive substring test without allocating. An empty needle matches everything.
pub fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    let (h, n) = (haystack.as_bytes(), needle.as_bytes());
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

/// The role an attribute plays in the health engines (ids with a widely shared meaning only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    ReallocatedSectors,
    SpinRetry,
    ReportedUncorrect,
    ReallocationEvents,
    PendingSectors,
    OfflineUncorrectable,
    UdmaCrc,
    Temperature,
    PowerOnTime,
    PowerCycles,
    /// Normalized value is the remaining life percentage (wear-out style SSD attributes).
    SsdLifeRemaining,
    /// Normalized value is the remaining spare/reserved space percentage.
    SsdSpareRemaining,
    Other,
}

pub fn role(id: u8) -> Role {
    match id {
        5 => Role::ReallocatedSectors,
        9 => Role::PowerOnTime,
        10 => Role::SpinRetry,
        12 => Role::PowerCycles,
        170 | 232 => Role::SsdSpareRemaining,
        177 | 231 | 233 => Role::SsdLifeRemaining,
        187 => Role::ReportedUncorrect,
        190 | 194 => Role::Temperature,
        196 => Role::ReallocationEvents,
        197 => Role::PendingSectors,
        198 => Role::OfflineUncorrectable,
        199 => Role::UdmaCrc,
        _ => Role::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generic_names() {
        assert_eq!(generic_name(5), Some("Reallocated Sectors Count"));
        assert_eq!(generic_name(9), Some("Power-On Hours"));
        assert_eq!(generic_name(194), Some("Temperature"));
        assert_eq!(generic_name(199), Some("UltraDMA CRC Error Count"));
        assert_eq!(generic_name(0), None);
        assert_eq!(generic_name(250), Some("Read Error Retry Rate"));
        assert_eq!(attribute_name(&[], "X", 0x77), UNKNOWN_NAME);
    }

    #[test]
    fn overrides_win_and_are_case_insensitive() {
        let o = [
            NameOverride { model_contains: "acme ssd", id: 233, name: "Acme Flash Wear" },
            NameOverride { model_contains: "", id: 250, name: "Everything Override" },
        ];
        assert_eq!(attribute_name(&o, "ACME SSD 128", 233), "Acme Flash Wear");
        assert_eq!(attribute_name(&o, "Other Brand", 233), "Media Wearout Indicator");
        assert_eq!(attribute_name(&o, "Other Brand", 250), "Everything Override");
        assert_eq!(attribute_name(&o, "Other Brand", 5), "Reallocated Sectors Count");
    }

    #[test]
    fn substring_search_edges() {
        assert!(contains_ignore_case("abc", ""));
        assert!(!contains_ignore_case("ab", "abc"));
        assert!(contains_ignore_case("xxABCxx", "abc"));
        assert!(!contains_ignore_case("", "a"));
    }

    #[test]
    fn vendor_families() {
        let f = |m: &str, ssd: bool| ssd_family(m, ssd).map(|f| f.name);
        assert_eq!(f("Samsung SSD 870 EVO 1TB", true), Some("Samsung"));
        assert_eq!(f("SAMSUNG HD103SJ", false), None); // Samsung hard disk: generic names
        assert_eq!(f("CT1000MX500SSD1", true), Some("Crucial / Micron"));
        assert_eq!(f("KINGSTON SA400S37240G", true), Some("Kingston A400"));
        assert_eq!(f("INTEL SSDSC2KW256G8", true), Some("Intel / Solidigm"));
        assert_eq!(f("WDC WDS500G2B0A-00SM50", true), Some("Western Digital"));
        assert_eq!(f("WDC WD40EFRX-68N32N0", false), None);
        assert_eq!(f("ST2000DM008-2FR102", false), None);
        assert_eq!(f("Generic Flash 128", true), None);
        // Same id, vendor meanings.
        assert_eq!(attribute_name_for("Samsung SSD 860 EVO", true, 177), "Wear Leveling Count");
        assert_eq!(attribute_name_for("CT500MX500SSD1", true, 202), "Percent Lifetime Used");
        assert_eq!(attribute_name_for("Generic Flash 128", true, 192), "Unsafe Shutdown Count");
        assert_eq!(attribute_name_for("ST2000DM008", false, 192), "Power-Off Retract Count");
        assert_eq!(attribute_name_for("ST2000DM008", false, 0x77), UNKNOWN_NAME);
    }

    #[test]
    fn roles() {
        assert_eq!(role(197), Role::PendingSectors);
        assert_eq!(role(233), Role::SsdLifeRemaining);
        assert_eq!(role(77), Role::Other);
    }
}
