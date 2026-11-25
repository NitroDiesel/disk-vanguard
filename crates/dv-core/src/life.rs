//! Estimated remaining lifetime.
//!
//! Two estimates are combined and the smaller one wins:
//! * an age heuristic:
//!   `(expected_life - thermal_penalty - power_on_time) * (health / 100)^2`, never below `health` days;
//! * a trend from a Theil-Sen (median of pairwise slopes) line over `(timestamp, health)` samples, extrapolated to
//!   the `end_health` level. Theil-Sen ignores isolated outliers; the estimate carries a `confident` flag that is
//!   only set when there are enough samples over enough time and the line fits them.
//!
//! The thermal penalty counts every recorded day: [`parse_day_line`] accepts any line with at least the max and
//! average temperature.
use crate::fmath::round_ties_even;

const DAY_S: f64 = 86_400.0;
/// Samples used by the regression; longer histories are thinned evenly (keeps the O(n^2) step on the stack).
const MAX_SAMPLES: usize = 64;
const MAX_PAIRS: usize = MAX_SAMPLES * (MAX_SAMPLES - 1) / 2;

/// One health observation. `t_s` is any monotonic clock in seconds (usually Unix time).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    pub t_s: u64,
    pub health: u8,
}

/// Daily temperature summary, as stored in the history.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DayTemp {
    pub max_c: i16,
    pub avg_c: f32,
}

/// Parses a stored day line `max,avg[,...]`. Extra trailing fields are fine, which is the fix for the 3-field-only
/// check of the original.
pub fn parse_day_line(line: &str) -> Option<DayTemp> {
    let mut it = line.split(',');
    let max_c = it.next()?.trim().parse::<i16>().ok()?;
    let avg_c = it.next()?.trim().parse::<f32>().ok()?;
    avg_c.is_finite().then_some(DayTemp { max_c, avg_c })
}

/// Extra "aging days" charged to a day that ran hot. Each column charges the highest step reached.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThermalPolicy {
    /// `(average >= temp, days)` in descending temperature order.
    pub avg_steps: [(f32, u32); 4],
    /// `(maximum >= temp, days)` in descending temperature order.
    pub max_steps: [(i16, u32); 4],
}

impl Default for ThermalPolicy {
    fn default() -> Self {
        Self {
            avg_steps: [(56.0, 30), (52.0, 15), (48.0, 5), (44.0, 1)],
            max_steps: [(70, 30), (65, 15), (60, 3), (55, 1)],
        }
    }
}

impl ThermalPolicy {
    /// Total aging days over the stored days.
    pub fn penalty_days(&self, days: &[DayTemp]) -> u32 {
        days.iter()
            .map(|d| {
                let a = self.avg_steps.iter().find(|(t, _)| d.avg_c >= *t).map_or(0, |s| s.1);
                let m = self.max_steps.iter().find(|(t, _)| d.max_c >= *t).map_or(0, |s| s.1);
                a + m
            })
            .fold(0u32, u32::saturating_add)
    }
}

/// Tunables of the estimate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LifetimeParams {
    /// Expected service life of a drive in days.
    pub expected_life_days: u32,
    /// Results above this are reported as "more than".
    pub cap_days: u32,
    /// Health level at which the drive is considered at the end of its life.
    pub end_health: u8,
    pub min_samples: usize,
    pub min_span_days: u32,
    /// A sample fits the line when it is within this many health points.
    pub fit_tolerance: u8,
}

impl Default for LifetimeParams {
    fn default() -> Self {
        Self { expected_life_days: 1825, cap_days: 1000, end_health: 10, min_samples: 5, min_span_days: 14, fit_tolerance: 3 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    /// Age and health only.
    Heuristic,
    /// The measured health trend reaches the end level sooner than the heuristic.
    Trend,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LifetimeInput<'a> {
    pub power_on_seconds: u64,
    /// `None` is treated as 100.
    pub health: Option<u8>,
    /// Chronological health history.
    pub samples: &'a [Sample],
    /// From [`ThermalPolicy::penalty_days`].
    pub thermal_penalty_days: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LifetimeEstimate {
    /// Whole days left, at most `cap_days`.
    pub remaining_days: u32,
    /// The real value is above `cap_days` (show "more than ...").
    pub more_than_cap: bool,
    /// The trend line had enough data and fits it; the number is backed by measurements, not only by age.
    pub confident: bool,
    pub basis: Basis,
    /// Fitted health change per day (negative = declining), when a line could be fitted.
    pub slope_per_day: Option<f32>,
}

/// Fitted health line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Trend {
    pub slope_per_day: f64,
    /// Fitted health at the newest sample.
    pub health_now: f64,
    pub samples_used: usize,
    pub span_days: f64,
    pub confident: bool,
}

fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_unstable_by(f64::total_cmp);
    let n = v.len();
    if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 }
}

/// Fits a robust line to the samples. `None` with fewer than two usable samples or no time span.
pub fn fit_trend(samples: &[Sample], p: &LifetimeParams) -> Option<Trend> {
    let n_all = samples.len();
    if n_all < 2 {
        return None;
    }
    let n = n_all.min(MAX_SAMPLES);
    let t0 = samples.iter().map(|s| s.t_s).min()?;
    let mut xs = [0f64; MAX_SAMPLES];
    let mut ys = [0f64; MAX_SAMPLES];
    for i in 0..n {
        // Evenly thinned when there are more samples than we keep, always including the first and the last.
        let idx = if n_all <= MAX_SAMPLES { i } else { i * (n_all - 1) / (MAX_SAMPLES - 1) };
        xs[i] = (samples[idx].t_s - t0) as f64 / DAY_S;
        ys[i] = f64::from(samples[idx].health);
    }
    let mut slopes = [0f64; MAX_PAIRS];
    let mut k = 0;
    for i in 0..n {
        for j in (i + 1)..n {
            let dx = xs[j] - xs[i];
            if dx != 0.0 {
                slopes[k] = (ys[j] - ys[i]) / dx;
                k += 1;
            }
        }
    }
    if k == 0 {
        return None;
    }
    let slope = median(&mut slopes[..k]);
    let mut resid = [0f64; MAX_SAMPLES];
    for i in 0..n {
        resid[i] = ys[i] - slope * xs[i];
    }
    let intercept = median(&mut resid[..n]);
    let (mut x_min, mut x_max) = (xs[0], xs[0]);
    for &x in &xs[1..n] {
        x_min = x_min.min(x);
        x_max = x_max.max(x);
    }
    let span_days = x_max - x_min;
    let tol = f64::from(p.fit_tolerance);
    let fitting = (0..n).filter(|&i| (ys[i] - (intercept + slope * xs[i])).abs() <= tol).count();
    let confident = n >= p.min_samples && span_days >= f64::from(p.min_span_days) && fitting * 10 >= n * 7;
    Some(Trend { slope_per_day: slope, health_now: intercept + slope * x_max, samples_used: n, span_days, confident })
}

/// Combines the heuristic and the trend.
pub fn estimate(input: &LifetimeInput<'_>, p: &LifetimeParams) -> LifetimeEstimate {
    let health = f64::from(input.health.unwrap_or(100).min(100));
    let life_days = f64::from(p.expected_life_days) - f64::from(input.thermal_penalty_days);
    let used_days = input.power_on_seconds as f64 / DAY_S;
    let ratio = health / 100.0;
    // Never below `health` days: a drive that still reports some health is not given less than that.
    let heuristic = ((life_days - used_days) * ratio * ratio).max(health);

    let trend = fit_trend(input.samples, p);
    let mut remaining = heuristic;
    let mut basis = Basis::Heuristic;
    if let Some(t) = trend.filter(|t| t.confident && t.slope_per_day < -1e-9) {
        let to_end = ((t.health_now - f64::from(p.end_health)) / -t.slope_per_day).max(0.0);
        if to_end < remaining {
            remaining = to_end;
            basis = Basis::Trend;
        }
    }
    let cap = f64::from(p.cap_days);
    let more_than_cap = remaining > cap;
    let days = round_ties_even(remaining.clamp(0.0, cap)) as u32;
    LifetimeEstimate {
        remaining_days: days,
        more_than_cap,
        confident: trend.is_some_and(|t| t.confident),
        basis,
        slope_per_day: trend.map(|t| t.slope_per_day as f32),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 86_400;

    fn linear(n: u64, step_days: u64, start: u8, drop_per_step: u8) -> alloc::vec::Vec<Sample> {
        (0..n).map(|i| Sample { t_s: 1_700_000_000 + i * step_days * DAY, health: start - (i as u8) * drop_per_step }).collect()
    }

    fn input(health: u8, pot_days: u64, samples: &[Sample]) -> LifetimeInput<'_> {
        LifetimeInput { power_on_seconds: pot_days * DAY, health: Some(health), samples, thermal_penalty_days: 0 }
    }

    #[test]
    fn day_line_accepts_three_and_six_fields() {
        // The original only accepted exactly 3 fields; the 6-field lines the app itself writes must count too.
        assert_eq!(parse_day_line("48,46.25,4"), Some(DayTemp { max_c: 48, avg_c: 46.25 }));
        assert_eq!(parse_day_line("48,46.25,4,99,38,12178447"), Some(DayTemp { max_c: 48, avg_c: 46.25 }));
        assert_eq!(parse_day_line("48,46.25"), Some(DayTemp { max_c: 48, avg_c: 46.25 }));
        assert_eq!(parse_day_line("48"), None);
        assert_eq!(parse_day_line("x,1"), None);
        assert_eq!(parse_day_line(""), None);
        assert_eq!(parse_day_line("1,NaN"), None);
    }

    #[test]
    fn thermal_penalty_steps() {
        let p = ThermalPolicy::default();
        let d = |max_c, avg_c| DayTemp { max_c, avg_c };
        assert_eq!(p.penalty_days(&[]), 0);
        assert_eq!(p.penalty_days(&[d(40, 35.0)]), 0);
        assert_eq!(p.penalty_days(&[d(55, 44.0)]), 2);
        assert_eq!(p.penalty_days(&[d(61, 49.0)]), 3 + 5);
        assert_eq!(p.penalty_days(&[d(70, 56.0)]), 60);
        assert_eq!(p.penalty_days(&[d(40, 35.0), d(66, 53.0)]), 30);
    }

    #[test]
    fn heuristic_matches_the_documented_formula() {
        let p = LifetimeParams::default();
        // (1825 - 365) * 0.5^2 = 365
        let e = estimate(&input(50, 365, &[]), &p);
        assert_eq!((e.remaining_days, e.more_than_cap, e.confident, e.basis), (365, false, false, Basis::Heuristic));
        // health None = 100, young drive -> more than 1000 days
        let e = estimate(&LifetimeInput { health: None, ..input(100, 0, &[]) }, &p);
        assert_eq!((e.remaining_days, e.more_than_cap), (1000, true));
        // Never below `health` days.
        let e = estimate(&input(10, 1800, &[]), &p);
        assert_eq!(e.remaining_days, 10);
        // Past the expected life.
        assert_eq!(estimate(&input(0, 4000, &[]), &p).remaining_days, 0);
    }

    #[test]
    fn thermal_penalty_shortens_life() {
        let p = LifetimeParams::default();
        let base = estimate(&input(100, 1000, &[]), &p).remaining_days;
        assert_eq!(base, 825);
        let hot = estimate(&LifetimeInput { thermal_penalty_days: 100, ..input(100, 1000, &[]) }, &p).remaining_days;
        assert_eq!(hot, 725);
    }

    #[test]
    fn trend_extrapolates_a_clean_decline() {
        let p = LifetimeParams::default();
        // 1 point per 10 days from 100 down to 90 over 100 days: -0.1/day, end at 10 -> 800 days.
        let s = linear(11, 10, 100, 1);
        let t = fit_trend(&s, &p).unwrap();
        assert!((t.slope_per_day + 0.1).abs() < 1e-9);
        assert!((t.health_now - 90.0).abs() < 1e-9);
        assert!(t.confident);
        let e = estimate(&input(90, 100, &s), &p);
        assert_eq!(e.remaining_days, 800);
        assert_eq!(e.basis, Basis::Trend);
        assert!(e.confident && !e.more_than_cap);
        assert!((e.slope_per_day.unwrap() + 0.1).abs() < 1e-6);
    }

    #[test]
    fn trend_is_robust_to_an_outlier() {
        let p = LifetimeParams::default();
        let mut s = linear(11, 10, 100, 1);
        s[5].health = 20; // glitch
        let t = fit_trend(&s, &p).unwrap();
        assert!((t.slope_per_day + 0.1).abs() < 0.01, "slope {}", t.slope_per_day);
        assert!(t.confident);
    }

    #[test]
    fn short_or_noisy_history_is_not_confident() {
        let p = LifetimeParams::default();
        // Too few samples.
        let s = linear(3, 10, 100, 5);
        let e = estimate(&input(90, 100, &s), &p);
        assert!(!e.confident);
        assert_eq!(e.basis, Basis::Heuristic);
        // Enough samples but over only 4 days.
        let s: alloc::vec::Vec<_> = (0..6).map(|i| Sample { t_s: i * DAY, health: 100 - i as u8 }).collect();
        assert!(!fit_trend(&s, &p).unwrap().confident);
        // Erratic samples that do not follow a line.
        let h = [100u8, 60, 95, 55, 90, 50, 85, 45, 80, 40];
        let s: alloc::vec::Vec<_> = h.iter().enumerate().map(|(i, &h)| Sample { t_s: i as u64 * 5 * DAY, health: h }).collect();
        assert!(!fit_trend(&s, &p).unwrap().confident);
    }

    #[test]
    fn flat_history_keeps_the_heuristic() {
        let p = LifetimeParams::default();
        let s: alloc::vec::Vec<_> = (0..10).map(|i| Sample { t_s: i * 10 * DAY, health: 98 }).collect();
        let e = estimate(&input(98, 100, &s), &p);
        assert!(e.confident);
        assert_eq!(e.basis, Basis::Heuristic);
        assert!(e.more_than_cap);
    }

    #[test]
    fn trend_never_extends_the_heuristic() {
        let p = LifetimeParams::default();
        // Very slow decline: the trend says > 1000 days, the heuristic for a half-used drive says less.
        let s: alloc::vec::Vec<_> = (0..10).map(|i| Sample { t_s: i * 20 * DAY, health: if i < 5 { 60 } else { 59 } }).collect();
        let e = estimate(&input(50, 365, &s), &p);
        assert_eq!(e.remaining_days, 365);
        assert_eq!(e.basis, Basis::Heuristic);
    }

    #[test]
    fn degenerate_inputs() {
        let p = LifetimeParams::default();
        assert!(fit_trend(&[], &p).is_none());
        assert!(fit_trend(&[Sample { t_s: 1, health: 90 }], &p).is_none());
        // All samples at the same instant: no time span.
        let s = [Sample { t_s: 5, health: 90 }, Sample { t_s: 5, health: 80 }];
        assert!(fit_trend(&s, &p).is_none());
        // Unsorted input does not panic.
        let s = [Sample { t_s: 100 * DAY, health: 90 }, Sample { t_s: 0, health: 100 }];
        assert!(fit_trend(&s, &p).is_some());
    }

    #[test]
    fn long_history_is_thinned() {
        let p = LifetimeParams::default();
        // 200 daily samples, -0.05/day.
        let s: alloc::vec::Vec<_> = (0..200u64).map(|i| Sample { t_s: i * DAY, health: 100 - (i / 20) as u8 }).collect();
        let t = fit_trend(&s, &p).unwrap();
        assert_eq!(t.samples_used, MAX_SAMPLES);
        assert!((t.slope_per_day + 0.05).abs() < 0.01);
    }
}
