//! Device identity used to bind safety capabilities.

use dv_safety::DeviceId;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn fnv1a(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

/// `DeviceId` = 64-bit FNV-1a of `model`, a 0x00 separator, then `serial`. Both are trimmed of surrounding
/// whitespace and NULs first, so the same drive hashes the same whether the strings came from IDENTIFY (space
/// padded) or from a storage descriptor (trimmed). Case is kept.
pub fn device_id(model: &str, serial: &str) -> DeviceId {
    fn trim(s: &str) -> &[u8] {
        s.trim_matches(|c: char| c.is_whitespace() || c == '\0').as_bytes()
    }
    let h = fnv1a(FNV_OFFSET, trim(model));
    let h = fnv1a(h, &[0]);
    DeviceId(fnv1a(h, trim(serial)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a_reference_vectors() {
        assert_eq!(fnv1a(FNV_OFFSET, b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(FNV_OFFSET, b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a(FNV_OFFSET, b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn padding_does_not_change_the_id() {
        assert_eq!(device_id("Samsung SSD 970 EVO Plus 1TB   ", " S4EWNX0R123456 \0"), device_id("Samsung SSD 970 EVO Plus 1TB", "S4EWNX0R123456"));
    }

    #[test]
    fn separator_prevents_concatenation_collisions() {
        assert_ne!(device_id("AB", "C"), device_id("A", "BC"));
    }
}
