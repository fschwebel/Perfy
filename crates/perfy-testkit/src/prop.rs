//! Deterministic property tests.
//!
//! `check("name", cases, |rng, case| ...)` runs the property for `cases` generated inputs. The base seed
//! is derived from the property name (stable across runs) unless `PERFY_TEST_SEED` overrides it;
//! `PERFY_TEST_CASES_SCALE` multiplies the case count (slow campaigns). A failure panics with the seed and the
//! case index, and `PERFY_TEST_SEED=<seed> PERFY_TEST_CASE=<index>` replays that single case.

use crate::rng::Rng;

/// FNV-1a 64-bit hash, used to derive a stable seed from the property name.
fn fnv1a(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn env_u64(name: &str) -> Option<u64> {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok())
}

/// Seed of one case, so that any case can be replayed on its own.
pub fn case_seed(base: u64, case: u64) -> u64 {
    base ^ case.wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

/// Runs `property` for `cases` deterministic inputs; panics with replay information on the first failure.
pub fn check<F>(name: &str, cases: u64, mut property: F)
where
    F: FnMut(&mut Rng, u64) -> Result<(), String>,
{
    let base = env_u64("PERFY_TEST_SEED").unwrap_or_else(|| fnv1a(name));
    let scale = env_u64("PERFY_TEST_CASES_SCALE").unwrap_or(1).max(1);
    let only = env_u64("PERFY_TEST_CASE");
    let total = cases.saturating_mul(scale);
    let range: Box<dyn Iterator<Item = u64>> = match only {
        Some(c) => Box::new(std::iter::once(c)),
        None => Box::new(0..total),
    };
    for case in range {
        let mut rng = Rng::new(case_seed(base, case));
        if let Err(message) = property(&mut rng, case) {
            panic!(
                "property {name:?} failed at case {case}: {message}\n\
                 replay: PERFY_TEST_SEED={base} PERFY_TEST_CASE={case}"
            );
        }
    }
}

/// The values a judgement of values by their ranges meets at its edges or never expects: 0 and -0, a NaN, the
/// infinities, the largest and the smallest finite numbers, the smallest positive one, and -1 (a vendor's "not
/// available").
const ABSURD: [f64; 9] = [
    0.0,
    -0.0,
    f64::NAN,
    f64::INFINITY,
    f64::NEG_INFINITY,
    f64::MAX,
    f64::MIN,
    f64::MIN_POSITIVE,
    -1.0,
];

/// A record of `N` optional values for a property test of a judgement of records by the ranges of their values
/// (`ranges`, one per value, inclusive): `perfy-model` `rmsdk::tests` and `perfy-broker` `broker::rmsdk_version_tests`
/// judge the same records. Each value is drawn alone: absent (one chance in four), 0 (one in four, so that records
/// whose values are all 0 or absent come up), an absurd value (one in eight), an edge of its range (one in eight: a
/// bound, or a step of 1 %, at least 0.001, beyond one), or a value inside its range, kept within -1e4 and 1e4 (one
/// in four).
pub fn values_in_ranges<const N: usize>(
    rng: &mut Rng,
    ranges: &[(f64, f64); N],
) -> [Option<f64>; N] {
    ranges.map(|(min, max)| match rng.below(8) {
        0 | 1 => None,
        2 | 3 => Some(0.0),
        4 => Some(ABSURD[rng.below(ABSURD.len() as u64) as usize]),
        5 => {
            let step = |bound: f64| (bound.abs() * 0.01).max(0.001);
            let edges = [min, max, min - step(min), max + step(max)];
            Some(edges[rng.below(edges.len() as u64) as usize])
        }
        _ => {
            let (lo, hi) = (min.max(-1e4), max.min(1e4));
            Some(lo + rng.unit_f64() * (hi - lo))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every kind of value comes up, and a value drawn inside its range stays in it.
    #[test]
    fn values_in_ranges_draw_every_kind_of_value() {
        let ranges = [(1.0, 10_000.0), (-40.0, 200.0), (0.5, 2.0)];
        let mut seen = [false; 5];
        check("values-in-ranges", 2_000, |rng, _| {
            for (value, (min, max)) in values_in_ranges(rng, &ranges).iter().zip(ranges) {
                let kind = match value {
                    None => 0,
                    Some(v) if *v == 0.0 && v.is_sign_positive() => 1,
                    Some(v) if v.is_nan() || ABSURD.contains(v) => 2,
                    Some(v) if *v < min || *v > max || *v == min || *v == max => 3,
                    Some(_) => 4,
                };
                seen[kind] = true;
            }
            Ok(())
        });
        assert_eq!(seen, [true; 5]);
    }

    #[test]
    fn runs_every_case_with_independent_seeds() {
        let mut seen = Vec::new();
        check("collect-first-draws", 5, |rng, _| {
            seen.push(rng.next_u64());
            Ok(())
        });
        assert_eq!(seen.len(), 5);
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), 5, "cases must not share seeds");
    }

    #[test]
    fn failure_reports_replay_information() {
        let caught = std::panic::catch_unwind(|| {
            check("always-fails", 3, |_, case| {
                if case == 2 {
                    Err("boom".into())
                } else {
                    Ok(())
                }
            })
        });
        let message = caught
            .expect_err("the property fails")
            .downcast::<String>()
            .expect("panic payload is a String");
        assert!(message.contains("case 2"), "{message}");
        assert!(message.contains("PERFY_TEST_SEED="), "{message}");
        assert!(message.contains("boom"), "{message}");
    }

    #[test]
    fn seeds_are_stable_for_a_name() {
        assert_eq!(fnv1a("abc"), fnv1a("abc"));
        assert_ne!(fnv1a("abc"), fnv1a("abd"));
    }
}
