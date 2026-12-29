//! The one rounding rule of every list of shares: what limited a period, a session, a workload or a compared unit, the
//! workloads of a period, the top programs (docs/design/ui.md section 3, "Shares"; item 623, A-08).
//!
//! - Largest remainders ([`listed`]): each share is rounded down, then the points that leaves go to the shares with the
//!   largest remainders, so a list that covers its whole adds up to 100 % and each figure is less than one point from
//!   the share it shows (BC-135).
//! - A list that covers a part of its whole is not brought to 100: the rest takes part in the rounding as a share that
//!   is not listed, so the listed ones never add up to more than 100.
//! - A share above zero that gets no point reads "under 1 %" ([`Digits::Whole`]) or "under 0.1 %" ([`Digits::Tenth`]),
//!   never "0 %". It counts as 0 in the sum: the other shares add up to 100 without it, however many there are.
//! - The states of a time and the limiters of its state Limited are rounded together, as two lists ([`split`]), so that
//!   Limited is the sum of its limiters, or as one ([`one_list`]): a limiter has one figure wherever it is listed.

use std::fmt;

/// The last digit a list of shares shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Digits {
    /// Whole percentages: 62 %.
    Whole,
    /// One decimal: 62.4 %.
    Tenth,
}

impl Digits {
    /// The points of a whole: 100 % in units of the last digit.
    const fn points(self) -> u32 {
        match self {
            Digits::Whole => 100,
            Digits::Tenth => 1000,
        }
    }

    /// The decimals of a percentage.
    pub const fn decimals(self) -> usize {
        match self {
            Digits::Whole => 0,
            Digits::Tenth => 1,
        }
    }
}

/// A share as a list shows it, rounded by [`listed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shown {
    points: u32,
    digits: Digits,
    above_zero: bool,
}

impl Shown {
    /// Whether there is nothing to list: a share of zero, not a small one.
    pub const fn is_zero(self) -> bool {
        !self.above_zero
    }

    /// This share and `other` of the same list as one entry ("Other (3)").
    pub const fn plus(self, other: Shown) -> Shown {
        Shown {
            points: self.points.saturating_add(other.points),
            digits: self.digits,
            above_zero: self.above_zero || other.above_zero,
        }
    }

    /// The points of the last digit this share takes in the sum of its list; 0 for an "under 1 %".
    pub const fn points(self) -> u32 {
        self.points
    }

    /// The share in words, its percentage written by `percent` with the given decimals: "62 %", "under 1 %".
    pub fn text(self, percent: impl Fn(f64, usize) -> String) -> String {
        let of = |points: u32| {
            percent(
                f64::from(points) * 100.0 / f64::from(self.digits.points()),
                self.digits.decimals(),
            )
        };
        if self.above_zero && self.points == 0 {
            // A no-break space: the words of one figure stay on one line.
            format!("under\u{a0}{}", of(1))
        } else {
            of(self.points)
        }
    }
}

/// The plain form of the command-line texts: "62 %", "under 1 %", with a decimal point and ordinary spaces.
impl fmt::Display for Shown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = self.text(|v, decimals| format!("{v:.decimals$} %"));
        f.pad(&text.replace('\u{a0}', " "))
    }
}

/// `parts` as a list of shares of `whole` shows them, by the rule of this module. A `whole` below the sum of the parts
/// (0 for "the parts are the whole") or not finite stands for their sum. A part that is not finite or not above zero
/// is zero.
pub fn listed(parts: &[f64], whole: f64, digits: Digits) -> Vec<Shown> {
    let clean = |w: f64| if w.is_finite() && w > 0.0 { w } else { 0.0 };
    // Divided by the largest value first: the sum of absurdly large parts stays finite.
    let scale = parts
        .iter()
        .chain([&whole])
        .map(|w| clean(*w))
        .fold(0.0, f64::max);
    let clean: Vec<f64> = parts
        .iter()
        .map(|w| if scale > 0.0 { clean(*w) / scale } else { 0.0 })
        .collect();
    let above_zero = |i: usize| parts.get(i).is_some_and(|w| w.is_finite() && *w > 0.0);
    let sum: f64 = clean.iter().sum();
    let rest = if whole.is_finite() && scale > 0.0 {
        (whole / scale - sum).max(0.0)
    } else {
        0.0
    };
    // The rest comes last: on equal remainders the listed shares take the points first.
    let weights: Vec<f64> = clean.iter().copied().chain([rest]).collect();
    apportion(&weights, digits.points())
        .into_iter()
        .take(clean.len())
        .enumerate()
        .map(|(i, points)| Shown {
            points,
            digits,
            above_zero: above_zero(i),
        })
        .collect()
}

/// `points` handed out to `weights` (none negative, their sum finite) by largest remainders: each takes its part
/// rounded down, then those with the largest remainders one more, the first on equal ones. All 0 without a weight.
fn apportion(weights: &[f64], points: u32) -> Vec<u32> {
    let total: f64 = weights.iter().sum();
    if total <= 0.0 {
        return vec![0; weights.len()];
    }
    let exact: Vec<f64> = weights
        .iter()
        .map(|w| w / total * f64::from(points))
        .collect();
    let mut out: Vec<u32> = exact
        .iter()
        .map(|e| e.floor().clamp(0.0, f64::from(points)) as u32)
        .collect();
    let given = out.iter().fold(0u32, |a, p| a.saturating_add(*p));
    let remainder = |i: usize| exact.get(i).map_or(0.0, |e| e - e.floor());
    let mut order: Vec<usize> = (0..exact.len()).collect();
    order.sort_by(|a, b| {
        remainder(*b)
            .total_cmp(&remainder(*a))
            .then_with(|| a.cmp(b))
    });
    for i in order
        .into_iter()
        .take(points.saturating_sub(given) as usize)
    {
        if let Some(p) = out.get_mut(i) {
            *p = p.saturating_add(1);
        }
    }
    out
}

/// The states of a time and the limiters of its state Limited, as two lists show them ([`split`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Split {
    pub states: Vec<Shown>,
    pub limiters: Vec<Shown>,
}

/// The shares of `whole` of the `states` of a time and of its `limiters`, rounded together so that the state at
/// `limited`, Limited, is the sum of its limiters: "Limited 62 %" beside "Limited by: GPU 62 %", where each list
/// rounded on its own could read 62 and 63.
///
/// The limiters are rounded as [`listed`] rounds them where they stand without the states (a session's line on
/// Bottlenecks and its heading on Sessions & events), so a limiter has one figure on every page. The points they leave
/// go to the other states by largest remainders, with the limited time that no listed limiter covers, which counts for
/// Limited. States that cover the whole add up to 100 %; a state's figure can be two points from its share, and a state
/// and a limiter less than a point apart can show in the other order.
///
/// Without a Limited state the lists are rounded each on its own.
pub fn split(
    states: &[f64],
    limited: Option<usize>,
    limiters: &[f64],
    whole: f64,
    digits: Digits,
) -> Split {
    let Some(limited) = limited.filter(|l| *l < states.len()) else {
        return Split {
            states: listed(states, whole, digits),
            limiters: listed(limiters, whole, digits),
        };
    };
    let clean = |w: f64| if w.is_finite() && w > 0.0 { w } else { 0.0 };
    let scale = states
        .iter()
        .chain(limiters)
        .chain([&whole])
        .map(|w| clean(*w))
        .fold(f64::MIN_POSITIVE, f64::max);
    let named: f64 = limiters.iter().map(|w| clean(*w) / scale).sum();
    let weights: Vec<f64> = states
        .iter()
        .enumerate()
        .map(|(i, w)| {
            let w = clean(*w) / scale;
            if i == limited {
                (w - named).max(0.0)
            } else {
                w
            }
        })
        .collect();
    let covered = named + weights.iter().sum::<f64>();
    let total = (clean(whole) / scale).max(covered);
    let limiters = listed(
        &limiters
            .iter()
            .map(|w| clean(*w) / scale)
            .collect::<Vec<_>>(),
        total,
        digits,
    );
    let by_limiter = limiters
        .iter()
        .fold(0u32, |a, s| a.saturating_add(s.points));
    let rest = (total - covered).max(0.0);
    let parts: Vec<f64> = weights.iter().copied().chain([rest]).collect();
    let left = digits.points().saturating_sub(by_limiter);
    let states = states
        .iter()
        .zip(apportion(&parts, left))
        .enumerate()
        .map(|(i, (w, points))| Shown {
            points: if i == limited {
                points.saturating_add(by_limiter)
            } else {
                points
            },
            digits,
            above_zero: clean(*w) > 0.0 || (i == limited && named > 0.0),
        })
        .collect();
    Split { states, limiters }
}

/// The shares of `whole` of `parts`, one list of the limiters (`true`) and the states of a time, with the figures of
/// [`split`]: those a limiter and a state have where they are listed apart (the visible period and the strips of
/// Bottlenecks, the legend of Measurements' lanes). Rounded as one list by [`listed`], 62.6 % beside 30.7 and 6.8 % read
/// "GPU 62 %" there and "GPU 63 %" on Sessions & events (second review of item 623).
pub fn one_list(parts: &[(f64, bool)], whole: f64, digits: Digits) -> Vec<Shown> {
    let of = |limiter: bool| -> Vec<f64> {
        parts
            .iter()
            .filter(|p| p.1 == limiter)
            .map(|p| p.0)
            .collect()
    };
    let limiters = of(true);
    let mut states = of(false);
    // Limited, the last state, is not listed: its limiters are.
    let limited = states.len();
    states.push(limiters.iter().filter(|w| w.is_finite() && **w > 0.0).sum());
    let shares = split(&states, Some(limited), &limiters, whole, digits);
    let (mut limiters, mut states) = (shares.limiters.into_iter(), shares.states.into_iter());
    parts
        .iter()
        .filter_map(|p| if p.1 { limiters.next() } else { states.next() })
        .collect()
}

/// One share (0 to 1) that no list holds, or one of a list whose shares overlap: rounded to the nearest, by the same
/// rule.
pub fn alone(share: f64, digits: Digits) -> Shown {
    listed(&[share], 1.0, digits)
        .first()
        .copied()
        .unwrap_or(Shown {
            points: 0,
            digits,
            above_zero: false,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whole(parts: &[f64], of: f64) -> Vec<String> {
        listed(parts, of, Digits::Whole)
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    /// The shares of the live text audit (A-08): 411, 218 and 61 of 690 s read 60 + 32 + 9 = 101 % rounded one by one.
    #[test]
    fn a_list_that_covers_its_whole_adds_up_to_100() {
        assert_eq!(whole(&[411.0, 218.0, 61.0], 690.0), ["59 %", "32 %", "9 %"]);
        assert_eq!(whole(&[1.0, 1.0, 1.0], 0.0), ["34 %", "33 %", "33 %"]);
        assert_eq!(whole(&[60.0, 30.0, 10.0], 0.0), ["60 %", "30 %", "10 %"]);
    }

    #[test]
    fn a_share_above_zero_without_a_point_reads_under_1() {
        assert_eq!(whole(&[409.0, 2.0], 411.0), ["100 %", "under 1 %"]);
        assert_eq!(whole(&[409.0, 0.0], 409.0), ["100 %", "0 %"]);
        assert!(listed(&[409.0, 0.0], 0.0, Digits::Whole)[1].is_zero());
        assert!(!listed(&[409.0, 2.0], 0.0, Digits::Whole)[1].is_zero());
    }

    /// A list of a part of its whole is not brought to 100, and does not pass it: 62.5 and 37.4 rounded one by one read
    /// 63 + 37, and 0.6 with 99.4 not listed reads 1 %.
    #[test]
    fn a_list_of_a_part_of_its_whole_is_not_brought_to_100() {
        assert_eq!(whole(&[30.0], 100.0), ["30 %"]);
        assert_eq!(whole(&[62.6, 37.3], 100.0), ["63 %", "37 %"]);
        assert_eq!(whole(&[33.5, 33.5, 32.6], 100.0), ["34 %", "33 %", "33 %"]);
        assert_eq!(whole(&[0.6], 100.0), ["1 %"]);
        assert_eq!(whole(&[0.4], 100.0), ["under 1 %"]);
    }

    #[test]
    fn a_list_with_one_decimal_adds_up_to_100_in_tenths() {
        let text = |parts: &[f64]| -> Vec<String> {
            listed(parts, 1.0, Digits::Tenth)
                .iter()
                .map(ToString::to_string)
                .collect()
        };
        assert_eq!(
            text(&[1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0]),
            ["33.4 %", "33.3 %", "33.3 %"]
        );
        // The shares of an Advice reply travel as f32.
        assert_eq!(
            text(&[f64::from(0.406_f32), f64::from(0.4_f32)]),
            ["40.6 %", "40.0 %"]
        );
        assert_eq!(
            text(&[f64::from(0.3_f32), f64::from(0.001_f32), 0.0004]),
            ["30.0 %", "0.1 %", "under 0.1 %"]
        );
    }

    /// Many tiny shares: the sum stays 100, each figure less than a point from its share, and the large share keeps its
    /// value instead of taking the points of the small ones.
    #[test]
    fn many_tiny_shares_do_not_push_the_sum_past_100() {
        let mut parts = vec![60.0];
        parts.extend(std::iter::repeat_n(0.4, 100));
        let shown = listed(&parts, 0.0, Digits::Whole);
        assert_eq!(shown.iter().map(|s| s.points()).sum::<u32>(), 100);
        assert_eq!(shown[0].to_string(), "60 %");
        assert_eq!(shown.last().map(ToString::to_string).unwrap(), "under 1 %");
    }

    fn texts(shares: &[Shown]) -> Vec<String> {
        shares.iter().map(ToString::to_string).collect()
    }

    /// Item 623, review: a session of 800 s, 500 limited by the GPU, 150 not limited and 150 capped. Rounded each on its
    /// own, the states read Limited 62 % and the limiters GPU 63 %.
    #[test]
    fn limited_is_the_sum_of_its_limiters() {
        let own = listed(&[500.0, 150.0, 150.0], 800.0, Digits::Whole);
        assert_eq!(texts(&own), ["62 %", "19 %", "19 %"]);
        let s = split(
            &[500.0, 150.0, 150.0],
            Some(0),
            &[500.0],
            800.0,
            Digits::Whole,
        );
        assert_eq!(texts(&s.states), ["63 %", "19 %", "18 %"]);
        assert_eq!(texts(&s.limiters), ["63 %"]);
    }

    /// Limited time that no listed limiter covers (the service sends the first ones) counts for Limited, and a time
    /// without a state (its seconds without a label) for none.
    #[test]
    fn limited_time_without_a_listed_limiter_counts_for_limited() {
        let s = split(
            &[100.0, 500.0],
            Some(1),
            &[300.0, 100.0],
            1000.0,
            Digits::Whole,
        );
        assert_eq!(texts(&s.states), ["10 %", "50 %"]);
        assert_eq!(texts(&s.limiters), ["30 %", "10 %"]);
    }

    /// Second review of item 623: an hour of which the GPU limited 2 254 s, 1 105 s were not limited and 241 s capped. As
    /// one list of three shares it read "GPU 62 %" beside "GPU 63 %" where the session's limiters are listed.
    #[test]
    fn a_limiter_has_one_figure_in_one_list_and_in_two() {
        let parts = [(1105.0, false), (2254.0, true), (241.0, false)];
        let one = one_list(&parts, 3600.0, Digits::Whole);
        assert_eq!(texts(&one), ["30 %", "63 %", "7 %"]);
        let s = split(
            &[2254.0, 1105.0, 241.0],
            Some(0),
            &[2254.0],
            3600.0,
            Digits::Whole,
        );
        assert_eq!(texts(&s.states), ["63 %", "30 %", "7 %"]);
        assert_eq!(listed(&[2254.0], 3600.0, Digits::Whole), s.limiters);
        let own = listed(&parts.map(|p| p.0), 3600.0, Digits::Whole);
        assert_eq!(
            texts(&own),
            ["31 %", "62 %", "7 %"],
            "each share on its own"
        );
    }

    /// Whatever the limiters and the states: one list has the figures of [`split`], adds up to 100 % when it covers its
    /// whole, and keeps the order of the shares among the limiters and among the states.
    #[test]
    fn one_list_has_the_figures_of_two_whatever_they_are() {
        perfy_testkit::check("shares-one-list", 3000, |rng, _| {
            let n = 1 + rng.below(12) as usize;
            let parts: Vec<(f64, bool)> = (0..n)
                .map(|_| (rng.below(5000) as f64, rng.chance(0.5)))
                .collect();
            let sum: f64 = parts.iter().map(|p| p.0).sum();
            let shown = one_list(&parts, sum, Digits::Whole);
            let fail = |what: &str| Err(format!("{what}: {parts:?} gave {shown:?}"));
            let total: u32 = shown.iter().map(|s| s.points()).sum();
            if shown.len() != n || (sum > 0.0 && total != 100) {
                return fail("the sum");
            }
            let limiters: Vec<f64> = parts.iter().filter(|p| p.1).map(|p| p.0).collect();
            let alone = listed(&limiters, sum, Digits::Whole);
            let here: Vec<Shown> = parts
                .iter()
                .zip(&shown)
                .filter(|(p, _)| p.1)
                .map(|(_, s)| *s)
                .collect();
            if here != alone {
                return fail("the limiters without the states");
            }
            for (a, x) in parts.iter().zip(&shown) {
                for (b, y) in parts.iter().zip(&shown) {
                    let apart = (a.0 - b.0) / sum * 100.0;
                    if a.0 > b.0 && x.points() < y.points() && (a.1 == b.1 || apart >= 1.0) {
                        return fail("the order");
                    }
                }
            }
            Ok(())
        });
    }

    #[test]
    fn absurd_lists_of_limiters_and_states_give_a_list() {
        let one = |parts: &[(f64, bool)], whole| texts(&one_list(parts, whole, Digits::Whole));
        assert_eq!(one(&[], 0.0), Vec::<String>::new());
        assert_eq!(one(&[(0.0, true), (f64::NAN, false)], 1.0), ["0 %", "0 %"]);
        assert_eq!(
            one(
                &[(f64::MAX, true), (f64::MAX, true), (f64::INFINITY, false)],
                0.0
            ),
            ["50 %", "50 %", "0 %"]
        );
        assert_eq!(
            one(&[(3.0, true), (-1.0, false)], f64::NAN),
            ["100 %", "0 %"]
        );
    }

    #[test]
    fn absurd_states_and_limiters_give_two_lists() {
        let tenth = Digits::Tenth;
        let s = split(&[], Some(0), &[1.0], 1.0, tenth);
        assert_eq!(
            (s.states.len(), texts(&s.limiters)),
            (0, vec!["100.0 %".to_owned()])
        );
        let s = split(
            &[f64::NAN, f64::MAX],
            Some(0),
            &[f64::MAX, -1.0],
            f64::INFINITY,
            tenth,
        );
        assert_eq!(texts(&s.states), ["50.0 %", "50.0 %"]);
        assert_eq!(texts(&s.limiters), ["50.0 %", "0.0 %"]);
        let s = split(&[0.0, 0.0], Some(1), &[0.0], 0.0, tenth);
        assert!(s.states.iter().chain(&s.limiters).all(|x| x.is_zero()));
        // More seconds limited by a resource than limited.
        let s = split(&[1.0, 3.0], Some(0), &[3.0], 4.0, Digits::Whole);
        assert_eq!(texts(&s.states), ["50 %", "50 %"]);
    }

    /// Whatever the states and the limiters: the limiters have the figures they have without the states, Limited is
    /// their sum (and the time no listed limiter covers), the states of a covered time add up to 100 %, each less than
    /// two points from its share.
    #[test]
    fn states_and_limiters_agree_whatever_they_are() {
        perfy_testkit::check("shares-split", 3000, |rng, _| {
            let digits = if rng.chance(0.5) {
                Digits::Whole
            } else {
                Digits::Tenth
            };
            let mut draw = |n: usize| -> Vec<f64> {
                (0..n)
                    .map(|_| {
                        if rng.chance(0.1) {
                            0.0
                        } else {
                            rng.below(5000) as f64
                        }
                    })
                    .collect()
            };
            let limiters = draw(8);
            let mut states = draw(4);
            let extra = draw(2);
            let named: f64 = limiters.iter().sum();
            let unnamed = if extra[0] > 2500.0 { extra[0] } else { 0.0 };
            states[1] = named + unnamed;
            let unlabelled = if extra[1] > 2500.0 { extra[1] } else { 0.0 };
            let whole = states.iter().sum::<f64>() + unlabelled;
            let s = split(&states, Some(1), &limiters, whole, digits);
            let fail =
                |what: &str| Err(format!("{what}: {states:?} {limiters:?} of {whole}: {s:?}"));
            if s.limiters != listed(&limiters, whole, digits) {
                return fail("the limiters without the states");
            }
            let by_limiter: u32 = s.limiters.iter().map(|x| x.points()).sum();
            if s.states[1].points() < by_limiter
                || (unnamed == 0.0 && s.states[1].points() != by_limiter)
            {
                return fail("the sum of the limiters");
            }
            let sum: u32 = s.states.iter().map(|x| x.points()).sum();
            if sum > digits.points() || (unlabelled == 0.0 && whole > 0.0 && sum != digits.points())
            {
                return fail("the sum of the states");
            }
            for (i, (w, x)) in states.iter().zip(&s.states).enumerate() {
                let exact = w / whole.max(1.0) * f64::from(digits.points());
                let limit = if i == 1 { 3.0 } else { 2.0 };
                if (f64::from(x.points()) - exact).abs() >= limit {
                    return fail("too far from its share");
                }
                if x.is_zero() != (*w <= 0.0) {
                    return fail("zero");
                }
            }
            Ok(())
        });
    }

    #[test]
    fn absurd_values_give_a_list() {
        assert_eq!(whole(&[], 0.0), Vec::<String>::new());
        assert_eq!(whole(&[0.0, -3.0, f64::NAN], 0.0), ["0 %", "0 %", "0 %"]);
        assert_eq!(whole(&[f64::INFINITY, 1.0], 1.0), ["0 %", "100 %"]);
        assert_eq!(whole(&[f64::MAX, f64::MAX], 0.0), ["50 %", "50 %"]);
        assert_eq!(whole(&[1.0], f64::NAN), ["100 %"]);
        assert_eq!(whole(&[1.0], f64::INFINITY), ["100 %"]);
        assert_eq!(whole(&[1.0], -5.0), ["100 %"]);
        assert_eq!(whole(&[f64::MIN_POSITIVE], 0.0), ["100 %"]);
        assert_eq!(whole(&[3.0, 1.0], 2.0), ["75 %", "25 %"]);
        assert_eq!(alone(f64::NAN, Digits::Whole).to_string(), "0 %");
        assert_eq!(alone(7.0, Digits::Whole).to_string(), "100 %");
    }

    /// Whatever the parts and the whole: the points add up to the whole's when the parts cover it, never pass it, each
    /// is less than one point from its share, a larger part never shows less than a smaller one, and only a part of
    /// zero is zero.
    #[test]
    fn the_rule_holds_whatever_the_parts() {
        perfy_testkit::check("shares-listed", 3000, |rng, _| {
            let n = 1 + rng.below(40) as usize;
            let parts: Vec<f64> = (0..n)
                .map(|_| {
                    if rng.chance(0.1) {
                        0.0
                    } else {
                        rng.unit_f64() * 10f64.powi(rng.below(9) as i32)
                    }
                })
                .collect();
            let sum: f64 = parts.iter().sum();
            let covers = rng.chance(0.5);
            let of = if covers {
                0.0
            } else {
                sum * (1.0 + rng.unit_f64())
            };
            let digits = if rng.chance(0.5) {
                Digits::Whole
            } else {
                Digits::Tenth
            };
            let shown = listed(&parts, of, digits);
            let full = digits.points();
            let given: u32 = shown.iter().map(|s| s.points()).sum();
            let fail = |what: &str| Err(format!("{what}: {parts:?} of {of} gave {shown:?}"));
            if shown.len() != n || given > full {
                return fail("the sum");
            }
            if covers && sum > 0.0 && given != full {
                return fail("a list that covers the whole");
            }
            for (part, s) in parts.iter().zip(&shown) {
                let exact = part / sum.max(of).max(f64::MIN_POSITIVE) * f64::from(full);
                if (f64::from(s.points()) - exact).abs() >= 1.0 + 1e-9 {
                    return fail("a point or more away");
                }
                if s.is_zero() != (*part <= 0.0) {
                    return fail("zero");
                }
            }
            for (a, x) in parts.iter().zip(&shown) {
                for (b, y) in parts.iter().zip(&shown) {
                    if a > b && x.points() < y.points() {
                        return fail("the order");
                    }
                }
            }
            Ok(())
        });
    }
}
