//! Bounds-checked little/big-endian readers for untrusted device buffers.

/// A buffer was too short or a field was inconsistent with the specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// Needed `need` bytes, had `have`.
    Short { need: usize, have: usize },
    /// A field held a value the specification does not allow.
    Invalid(&'static str),
}

pub(crate) fn need(b: &[u8], n: usize) -> Result<(), ParseError> {
    if b.len() < n { Err(ParseError::Short { need: n, have: b.len() }) } else { Ok(()) }
}

pub(crate) fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
pub(crate) fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
pub(crate) fn le64(b: &[u8], o: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[o..o + 8]);
    u64::from_le_bytes(a)
}
/// Little-endian unsigned integer of `n` (<= 16) bytes, saturating to u128.
pub(crate) fn le_n(b: &[u8], o: usize, n: usize) -> u128 {
    let mut v = 0u128;
    for i in (0..n).rev() {
        v = (v << 8) | b[o + i] as u128;
    }
    v
}
pub(crate) fn be16(b: &[u8], o: usize) -> u16 {
    u16::from_be_bytes([b[o], b[o + 1]])
}

/// ATA strings are stored as big-endian 16-bit words ("byte-swapped"); copies `words` words starting at word
/// `w` into `out`, un-swapping and trimming spaces/NULs. Returns the used length.
pub(crate) fn ata_string(b: &[u8], w: usize, words: usize, out: &mut [u8]) -> usize {
    let mut n = 0;
    for i in 0..words {
        let o = (w + i) * 2;
        for c in [b[o + 1], b[o]] {
            if n < out.len() {
                out[n] = if c.is_ascii_graphic() || c == b' ' { c } else { b' ' };
                n += 1;
            }
        }
    }
    trim(out, n)
}

/// Copies printable ASCII from `src` into `out` (non-printables become spaces), trims, returns length.
pub(crate) fn ascii_field(src: &[u8], out: &mut [u8]) -> usize {
    let mut n = 0;
    for &c in src {
        if n < out.len() {
            out[n] = if c.is_ascii_graphic() || c == b' ' { c } else { b' ' };
            n += 1;
        }
    }
    trim(out, n)
}

/// Byte-swapped ATA string of `words` words at word `w` as a `FixedStr`. The caller guarantees the range is in bounds.
pub(crate) fn ata_fixed<const N: usize>(b: &[u8], w: usize, words: usize) -> FixedStr<N> {
    let mut buf = [0u8; N];
    let n = ata_string(b, w, words, &mut buf);
    FixedStr::from_parts(buf, n)
}

/// Plain ASCII field (NVMe, SCSI) as a `FixedStr`, truncated to `N`.
pub(crate) fn ascii_fixed<const N: usize>(src: &[u8]) -> FixedStr<N> {
    let mut buf = [0u8; N];
    let n = ascii_field(src, &mut buf);
    FixedStr::from_parts(buf, n)
}

/// True if all bytes sum to zero modulo 256 (the ATA log / SMART data checksum rule).
pub(crate) fn checksum_ok(b: &[u8]) -> bool {
    b.iter().fold(0u8, |a, &x| a.wrapping_add(x)) == 0
}


fn trim(out: &mut [u8], n: usize) -> usize {
    let mut s = 0;
    while s < n && out[s] == b' ' {
        s += 1;
    }
    let mut e = n;
    while e > s && (out[e - 1] == b' ' || out[e - 1] == 0) {
        e -= 1;
    }
    out.copy_within(s..e, 0);
    e - s
}

/// Fixed-capacity ASCII string, so parsers stay `no_std` and allocation-free.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FixedStr<const N: usize> {
    len: u8,
    buf: [u8; N],
}

impl<const N: usize> FixedStr<N> {
    pub const fn empty() -> Self {
        Self { len: 0, buf: [0; N] }
    }
    pub(crate) fn from_parts(buf: [u8; N], len: usize) -> Self {
        Self { len: len.min(N) as u8, buf }
    }
    pub fn as_str(&self) -> &str {
        // Only ASCII graphic/space bytes are ever stored.
        core::str::from_utf8(&self.buf[..self.len as usize]).unwrap_or("")
    }
}

impl<const N: usize> core::fmt::Debug for FixedStr<N> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Debug::fmt(self.as_str(), f)
    }
}
impl<const N: usize> core::fmt::Display for FixedStr<N> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}
