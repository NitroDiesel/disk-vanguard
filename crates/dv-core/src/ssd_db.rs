//! A small built-in table of popular SSD families: form factor, controller, NAND and DRAM cache, from the makers'
//! published specifications. Matched by a case-insensitive substring of the model string; the first match wins, so
//! more specific entries come first. Fields a family does not fix (several controllers across batches, several form
//! factors) are left empty rather than guessed.

use alloc::string::String;

/// What the table knows about a drive family. Empty strings and zero mean "not fixed for this family".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SsdInfo {
    pub form_factor: &'static str,
    pub controller: &'static str,
    /// Bits per cell class: "SLC", "MLC", "TLC" or "QLC".
    pub cell: &'static str,
    /// 3D NAND layer count.
    pub layers: u16,
    /// NAND maker or product line ("Samsung V-NAND", "Kioxia BiCS4").
    pub nand_maker: &'static str,
    /// Whether the controller has its own DRAM cache; `None` when the family varies.
    pub dram: Option<bool>,
}

impl SsdInfo {
    /// "TLC, 96-layer Samsung V-NAND", or the parts that are known.
    pub fn nand_text(&self) -> String {
        let rest = match (self.layers, self.nand_maker) {
            (0, m) => String::from(m),
            (l, "") => alloc::format!("{l}-layer"),
            (l, m) => alloc::format!("{l}-layer {m}"),
        };
        match (self.cell, rest.is_empty()) {
            ("", _) => rest,
            (c, true) => String::from(c),
            (c, false) => alloc::format!("{c}, {rest}"),
        }
    }
}

const fn e(pattern: &'static str, form_factor: &'static str, controller: &'static str, cell: &'static str, layers: u16, nand_maker: &'static str, dram: Option<bool>) -> (&'static str, SsdInfo) {
    (pattern, SsdInfo { form_factor, controller, cell, layers, nand_maker, dram })
}

const M2: &str = "M.2 2280";
const SATA25: &str = "2.5\"";
const VNAND: &str = "Samsung V-NAND";

/// (model substring, info), most specific first.
const TABLE: &[(&str, SsdInfo)] = &[
    // Samsung NVMe
    e("SSD 990 PRO", M2, "Samsung Pascal", "TLC", 176, VNAND, Some(true)),
    e("SSD 980 PRO", M2, "Samsung Elpis", "TLC", 128, VNAND, Some(true)),
    e("SSD 980", M2, "Samsung Pablo", "TLC", 128, VNAND, Some(false)),
    e("SSD 970 EVO Plus", M2, "Samsung Phoenix", "TLC", 96, VNAND, Some(true)),
    e("SSD 970 EVO", M2, "Samsung Phoenix", "TLC", 64, VNAND, Some(true)),
    e("SSD 970 PRO", M2, "Samsung Phoenix", "MLC", 64, VNAND, Some(true)),
    e("SSD 960 EVO", M2, "Samsung Polaris", "TLC", 48, VNAND, Some(true)),
    e("SSD 960 PRO", M2, "Samsung Polaris", "MLC", 48, VNAND, Some(true)),
    e("MZVLB", M2, "Samsung Phoenix", "TLC", 0, VNAND, Some(true)),
    // Samsung SATA
    e("SSD 870 QVO", SATA25, "Samsung MKX", "QLC", 0, VNAND, Some(true)),
    e("SSD 870 EVO", SATA25, "Samsung MKX", "TLC", 128, VNAND, Some(true)),
    e("SSD 860 QVO", SATA25, "Samsung MJX", "QLC", 64, VNAND, Some(true)),
    e("SSD 860 EVO M.2", M2, "Samsung MJX", "TLC", 64, VNAND, Some(true)),
    e("SSD 860 EVO mSATA", "mSATA", "Samsung MJX", "TLC", 64, VNAND, Some(true)),
    e("SSD 860 EVO", SATA25, "Samsung MJX", "TLC", 64, VNAND, Some(true)),
    e("SSD 860 PRO", SATA25, "Samsung MJX", "MLC", 64, VNAND, Some(true)),
    e("SSD 850 PRO", SATA25, "Samsung MEX", "MLC", 32, VNAND, Some(true)),
    // Western Digital
    e("SN850X", M2, "Western Digital in-house", "TLC", 112, "Kioxia BiCS5", Some(true)),
    e("SN850", M2, "Western Digital in-house", "TLC", 96, "Kioxia BiCS4", Some(true)),
    e("SN770", M2, "Western Digital in-house", "TLC", 112, "Kioxia BiCS5", Some(false)),
    e("SN750", M2, "Western Digital in-house", "TLC", 64, "Kioxia BiCS3", Some(true)),
    e("SN570", M2, "Western Digital in-house", "TLC", 112, "Kioxia BiCS5", Some(false)),
    e("SN550", M2, "Western Digital in-house", "TLC", 96, "Kioxia BiCS4", Some(false)),
    e("SN530", "", "Western Digital in-house", "TLC", 96, "Kioxia BiCS4", Some(false)),
    // Crucial / Micron
    e("MX500", SATA25, "Silicon Motion SM2258", "TLC", 64, "Micron", Some(true)),
    e("BX500", SATA25, "Silicon Motion SM2258XT", "", 0, "", Some(false)),
    e("CT500P1SSD8", M2, "Silicon Motion SM2263", "QLC", 64, "Micron", Some(true)),
    e("CT1000P1SSD8", M2, "Silicon Motion SM2263", "QLC", 64, "Micron", Some(true)),
    e("CT2000P1SSD8", M2, "Silicon Motion SM2263", "QLC", 64, "Micron", Some(true)),
    // Intel
    e("SSDPEKNW", M2, "Silicon Motion SM2263", "QLC", 64, "Intel", Some(true)),
    e("SSDPEKNU", M2, "Silicon Motion SM2265", "QLC", 144, "Intel", Some(true)),
    // SK hynix
    e("SHGP31", M2, "SK hynix Cepheus", "TLC", 128, "SK hynix", Some(true)),
    // Kingston
    e("SKC3000", M2, "Phison E18", "TLC", 0, "", Some(true)),
    e("SA2000M8", M2, "Silicon Motion SM2263", "TLC", 96, "Intel", Some(true)),
    e("SA400", SATA25, "", "", 0, "", None),
];

/// The table entry for `model`, if any.
pub fn lookup(model: &str) -> Option<SsdInfo> {
    let m = model.to_ascii_lowercase();
    TABLE.iter().find(|(p, _)| m.contains(&p.to_ascii_lowercase())).map(|(_, i)| *i)
}

/// Form factor stated in the model string itself ("M.2", "mSATA"), for drives the table does not know.
pub fn form_factor_from_model(model: &str) -> Option<&'static str> {
    let m = model.to_ascii_lowercase();
    if m.contains("msata") {
        Some("mSATA")
    } else if m.contains("m.2") {
        Some("M.2")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specific_entries_win_and_text_is_short() {
        let evo_plus = lookup("Samsung SSD 970 EVO Plus 500GB").unwrap();
        assert_eq!(evo_plus.controller, "Samsung Phoenix");
        assert_eq!(evo_plus.nand_text(), "TLC, 96-layer Samsung V-NAND");
        assert_eq!(lookup("Samsung SSD 970 EVO 500GB").unwrap().layers, 64);
        assert_eq!(lookup("Samsung SSD 980 PRO 1TB").unwrap().controller, "Samsung Elpis");
        assert_eq!(lookup("Samsung SSD 980 1TB").unwrap().dram, Some(false));
        assert_eq!(lookup("Samsung SSD 860 EVO M.2 500GB").unwrap().form_factor, "M.2 2280");
        assert_eq!(lookup("Samsung SSD 860 EVO 500GB").unwrap().form_factor, "2.5\"");
        assert_eq!(lookup("WD_BLACK SN850X 1000GB").unwrap().nand_text(), "TLC, 112-layer Kioxia BiCS5");
        assert_eq!(lookup("CT1000MX500SSD1").unwrap().controller, "Silicon Motion SM2258");
        assert_eq!(lookup("WDC PC SN530 SDBPMPZ-512G-1001").unwrap().form_factor, "", "SN530 ships in several lengths");
        assert_eq!(lookup("KINGSTON SA400S37240G").unwrap().nand_text(), "");
        assert_eq!(lookup("Some Unknown Drive"), None);
        assert_eq!(form_factor_from_model("Samsung SSD 860 EVO mSATA 250GB"), Some("mSATA"));
    }
}
