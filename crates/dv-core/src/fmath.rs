//! Tiny float helpers that need no libm. Inputs here are always small, finite and bounded.

pub(crate) fn floor(x: f64) -> f64 {
    let t = x as i64 as f64;
    if t > x { t - 1.0 } else { t }
}

/// Round half to even (banker's rounding).
pub(crate) fn round_ties_even(x: f64) -> f64 {
    let f = floor(x);
    let d = x - f;
    if d < 0.5 {
        f
    } else if d > 0.5 {
        f + 1.0
    } else if (f as i64) & 1 == 0 {
        f
    } else {
        f + 1.0
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding() {
        assert_eq!(round_ties_even(0.5), 0.0);
        assert_eq!(round_ties_even(1.5), 2.0);
        assert_eq!(round_ties_even(2.5), 2.0);
        assert_eq!(round_ties_even(2.51), 3.0);
        assert_eq!(round_ties_even(-0.4), 0.0);
        assert_eq!(floor(-0.5), -1.0);
        assert_eq!(floor(3.9), 3.0);
    }

}
