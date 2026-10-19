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

#[cfg(test)]
mod tests {
    use super::*;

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
