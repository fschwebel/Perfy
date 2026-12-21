//! History size choices (#87, DEC-183, DEC-193): the seven choices the user picks in Settings, the days each keeps
//! per tier, and the size the whole history reaches with a choice.
//!
//! The tiers are those of the options document (docs/design/review-notes/design-options-82-87-88-2026-11-08.md §2):
//! raw samples and process rows, minute rollups, and the rest (hour rollups, events, sessions and the other
//! history; inventory snapshots and inventory changes are kept whatever the choice, RS-2). A tier is kept a number
//! of days or forever (`None`). Choice codes are stored in the settings file and sent on the wire, so they are
//! stable: never renumber or reuse one. A higher code keeps every tier at least as long as a lower one.
//!
//! [`estimate`] is pure: it takes the store's measured bytes per recorded day and share of time recording (the
//! efficiency statistics, storage.md §9) and never panics, whatever the input.

/// Days in a year of the estimates: the anchor of a choice that keeps every tier forever, and the yearly growth.
pub const DAYS_PER_YEAR: i64 = 365;

/// How much history the service keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum Choice {
    OneDay = 1,
    OneWeek = 2,
    OneMonth = 3,
    OneYear = 4,
    /// Retired from the list (item 218, DEC-198): it differed from Keep summaries only by deleting the hourly tier
    /// after 2 years. A stored or received code 5 still decodes; the service reads it as [`Choice::KeepSummaries`]
    /// ([`Choice::listed_equivalent`]), which keeps every tier at least as long, so nothing is deleted.
    TwoYears = 5,
    /// "Keep summaries" ("All" before DEC-193), the behaviour before #87 and the default (also after a rejected
    /// settings file, RS-4): raw 30 days, minute rollups 365 days, the rest forever.
    #[default]
    KeepSummaries = 6,
    /// "Keep everything" (DEC-193): every tier forever.
    KeepEverything = 7,
}

const ALL_CHOICES: [Choice; 7] = [
    Choice::OneDay,
    Choice::OneWeek,
    Choice::OneMonth,
    Choice::OneYear,
    Choice::TwoYears,
    Choice::KeepSummaries,
    Choice::KeepEverything,
];

const LISTED_CHOICES: [Choice; 6] = [
    Choice::OneDay,
    Choice::OneWeek,
    Choice::OneMonth,
    Choice::OneYear,
    Choice::KeepSummaries,
    Choice::KeepEverything,
];

/// The days one choice keeps per tier, counted before the current UTC day like `JobPolicy`'s `raw_days`; `None`
/// keeps a tier forever.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tiers {
    /// Raw samples and process rows.
    pub raw_days: Option<i64>,
    /// Minute rollups.
    pub minute_days: Option<i64>,
    /// Hour rollups, events, sessions and the rest of the history.
    pub rest_days: Option<i64>,
}

/// Whether a tier kept `a` days keeps at least what one kept `b` days keeps (`None`: forever).
pub fn keeps_at_least(a: Option<i64>, b: Option<i64>) -> bool {
    match (a, b) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(a), Some(b)) => a >= b,
    }
}

/// The days of a tier kept `new` days when that keeps less than `old` days (`None`: forever); `None` when `new`
/// keeps at least as much.
pub fn shortened(new: Option<i64>, old: Option<i64>) -> Option<i64> {
    new.filter(|_| !keeps_at_least(new, old))
}

impl Choice {
    /// The stable code (1-7).
    pub const fn code(self) -> u8 {
        self as u8
    }

    /// The choice of a stored or received code; `None` for any other code.
    pub fn from_code(code: u8) -> Option<Choice> {
        ALL_CHOICES.iter().copied().find(|c| c.code() == code)
    }

    /// Every choice, shortest first (the codes that decode, the retired one included).
    pub fn all() -> &'static [Choice] {
        &ALL_CHOICES
    }

    /// The choices Settings lists (item 218, DEC-198), shortest first: every choice but the retired
    /// [`Choice::TwoYears`].
    pub fn listed() -> &'static [Choice] {
        &LISTED_CHOICES
    }

    /// The listed choice this one is read as: [`Choice::TwoYears`] becomes [`Choice::KeepSummaries`] (it keeps
    /// every tier at least as long); every other choice is itself.
    pub const fn listed_equivalent(self) -> Choice {
        match self {
            Choice::TwoYears => Choice::KeepSummaries,
            other => other,
        }
    }

    /// The days kept per tier (options document §2, decision 2; DEC-193).
    pub const fn tiers(self) -> Tiers {
        let (raw_days, minute_days, rest_days) = match self {
            Choice::OneDay => (Some(1), Some(1), Some(1)),
            Choice::OneWeek => (Some(7), Some(7), Some(7)),
            Choice::OneMonth => (Some(30), Some(30), Some(30)),
            Choice::OneYear => (Some(30), Some(365), Some(365)),
            Choice::TwoYears => (Some(30), Some(365), Some(730)),
            Choice::KeepSummaries => (Some(30), Some(365), None),
            Choice::KeepEverything => (None, None, None),
        };
        Tiers {
            raw_days,
            minute_days,
            rest_days,
        }
    }
}

/// What one recorded day costs on this PC, and how much of the time it records (storage.md §9).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Profile {
    /// Payload bytes per recorded day of raw samples and process rows.
    pub raw_bytes_per_day: f64,
    /// Payload bytes per recorded day of minute rollups.
    pub minute_bytes_per_day: f64,
    /// Payload bytes per recorded day of hour rollups, events, sessions and the rest.
    pub rest_bytes_per_day: f64,
    /// File bytes per payload byte (pages, indexes, free space; 1.13 measured on 2026-11-08).
    pub overhead: f64,
    /// Share of wall-clock time recorded, 0 to 1 (a value above 1 counts as 1).
    pub recording_share: f64,
}

impl Profile {
    /// Whether every value is a finite, non-negative number.
    fn is_valid(&self) -> bool {
        [
            self.raw_bytes_per_day,
            self.minute_bytes_per_day,
            self.rest_bytes_per_day,
            self.overhead,
            self.recording_share,
        ]
        .into_iter()
        .all(|x| x.is_finite() && x >= 0.0)
    }

    /// The file bytes of the tiers when each holds `held(its retention)` days of recording.
    fn file_bytes(&self, tiers: &Tiers, held: impl Fn(Option<i64>) -> i64) -> u64 {
        // A product of finite values may overflow to infinity; `to_bytes` saturates it.
        let payload = self.raw_bytes_per_day * days(held(tiers.raw_days))
            + self.minute_bytes_per_day * days(held(tiers.minute_days))
            + self.rest_bytes_per_day * days(held(tiers.rest_days));
        to_bytes(payload * self.overhead * self.recording_share.min(1.0))
    }
}

/// The size the whole history reaches with one choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Estimate {
    /// File bytes once every tier kept a number of days is full (saturates at `u64::MAX`).
    pub bytes: u64,
    /// Days after which that size is reached: the longest tier kept a number of days, [`DAYS_PER_YEAR`] when every
    /// tier is kept forever.
    pub full_after_days: i64,
    /// Bytes the tiers kept forever add each year after that (saturates at `u64::MAX`); `None` when every tier is
    /// kept a number of days.
    pub yearly_growth_bytes: Option<u64>,
}

/// The size the whole history reaches with `choice` on a PC with `profile`, when, and what it grows by each year
/// after that; `None` when the profile holds a value that is not a finite number or is negative.
pub fn estimate(profile: &Profile, choice: Choice) -> Option<Estimate> {
    if !profile.is_valid() {
        return None;
    }
    let tiers = choice.tiers();
    let kept = [tiers.raw_days, tiers.minute_days, tiers.rest_days];
    let full_after_days = kept.into_iter().flatten().max().unwrap_or(DAYS_PER_YEAR);
    let bytes = profile.file_bytes(&tiers, |t| t.map_or(full_after_days, |d| d.max(0)));
    let yearly_growth_bytes = kept
        .contains(&None)
        .then(|| profile.file_bytes(&tiers, |t| if t.is_none() { DAYS_PER_YEAR } else { 0 }));
    Some(Estimate {
        bytes,
        full_after_days,
        yearly_growth_bytes,
    })
}

/// The file bytes the whole history holds with `choice` on a PC with `profile` once `age_days` days have passed
/// since recording began (a negative age counts as none); `None` when the profile holds a value that is not a
/// finite number or is negative.
pub fn size_after(profile: &Profile, choice: Choice, age_days: i64) -> Option<u64> {
    if !profile.is_valid() {
        return None;
    }
    let age = age_days.max(0);
    Some(profile.file_bytes(&choice.tiers(), |t| t.map_or(age, |d| d.clamp(0, age))))
}

#[allow(clippy::cast_precision_loss)] // a day count: exact up to 2^53 days, an estimate beyond
fn days(n: i64) -> f64 {
    n as f64
}

/// Whole bytes of a non-negative size; infinity saturates at `u64::MAX` and NaN, which the profile's checks rule
/// out, would give 0 (the `as` conversion saturates and never panics).
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn to_bytes(x: f64) -> u64 {
    x.round() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The options document's profile (§2): raw and process rows 27.05 MB per recorded day, minute rollups 1.8 MB,
    /// the rest 0.15 MB, file overhead 1.13.
    fn measured(share: f64) -> Profile {
        Profile {
            raw_bytes_per_day: 27.05e6,
            minute_bytes_per_day: 1.8e6,
            rest_bytes_per_day: 0.15e6,
            overhead: 1.13,
            recording_share: share,
        }
    }

    fn size(choice: Choice, share: f64) -> Estimate {
        estimate(&measured(share), choice).unwrap()
    }

    /// Rounded as the options document rounds: whole MB under 0.1 GB, else GB with two decimals.
    fn shown(bytes: u64) -> String {
        #[allow(clippy::cast_precision_loss)]
        let b = bytes as f64;
        if b < 1e8 {
            format!("{:.0} MB", b / 1e6)
        } else {
            format!("{:.2} GB", b / 1e9)
        }
    }

    #[test]
    fn tiers_are_the_options_documents_table_and_keep_everything_keeps_every_tier() {
        let table: Vec<_> = Choice::all()
            .iter()
            .map(|c| {
                let t = c.tiers();
                (c.code(), t.raw_days, t.minute_days, t.rest_days)
            })
            .collect();
        assert_eq!(
            table,
            [
                (1, Some(1), Some(1), Some(1)),
                (2, Some(7), Some(7), Some(7)),
                (3, Some(30), Some(30), Some(30)),
                (4, Some(30), Some(365), Some(365)),
                (5, Some(30), Some(365), Some(730)),
                (6, Some(30), Some(365), None),
                (7, None, None, None),
            ]
        );
    }

    /// The settings and the window treat a higher code as a longer history (a shortening is a lower code).
    #[test]
    fn a_higher_code_keeps_every_tier_at_least_as_long() {
        for w in Choice::all().windows(2) {
            let (a, b) = (w[0].tiers(), w[1].tiers());
            assert!(w[0].code() < w[1].code(), "{w:?}");
            assert!(
                keeps_at_least(b.raw_days, a.raw_days)
                    && keeps_at_least(b.minute_days, a.minute_days)
                    && keeps_at_least(b.rest_days, a.rest_days),
                "{w:?}"
            );
        }
    }

    #[test]
    fn a_tier_is_shortened_only_when_it_keeps_less() {
        let cases = [
            (Some(30), None, Some(30)),
            (Some(30), Some(365), Some(30)),
            (Some(365), Some(30), None),
            (Some(30), Some(30), None),
            (None, Some(30), None),
            (None, None, None),
        ];
        for (new, old, want) in cases {
            assert_eq!(shortened(new, old), want, "{new:?} from {old:?}");
        }
    }

    #[test]
    fn codes_round_trip_and_others_are_refused() {
        for &c in Choice::all() {
            assert_eq!(Choice::from_code(c.code()), Some(c));
        }
        for code in (0..=u8::MAX).filter(|c| !(1..=7).contains(c)) {
            assert_eq!(Choice::from_code(code), None, "{code}");
        }
    }

    #[test]
    fn the_default_is_keep_summaries() {
        assert_eq!(Choice::default(), Choice::KeepSummaries);
    }

    /// The bounded choices are the options document's; Keep summaries is anchored at 1 year, when its minute tier
    /// is full (DEC-193), and so is Keep everything.
    #[test]
    fn sizes_on_a_pc_on_all_day() {
        let got: Vec<(String, i64)> = Choice::all()
            .iter()
            .map(|&c| {
                let e = size(c, 1.0);
                (shown(e.bytes), e.full_after_days)
            })
            .collect();
        let want: Vec<(String, i64)> = [
            ("33 MB", 1),
            ("0.23 GB", 7),
            ("0.98 GB", 30),
            ("1.72 GB", 365),
            ("1.78 GB", 730),
            ("1.72 GB", 365),
            ("11.96 GB", 365),
        ]
        .iter()
        .map(|&(s, d)| (s.to_owned(), d))
        .collect();
        assert_eq!(got, want);
    }

    #[test]
    fn sizes_on_a_pc_on_49_percent_of_the_time() {
        let got: Vec<String> = Choice::all()
            .iter()
            .map(|&c| shown(size(c, 0.49).bytes))
            .collect();
        assert_eq!(
            got,
            [
                "16 MB", "0.11 GB", "0.48 GB", "0.84 GB", "0.87 GB", "0.84 GB", "5.86 GB"
            ]
        );
    }

    /// Keep summaries grows by its rest tier each year; Keep everything by a whole year of every tier, as much as
    /// its first year.
    #[test]
    fn only_the_choices_that_keep_a_tier_forever_grow() {
        let growth: Vec<Option<String>> = [1.0, 0.49]
            .iter()
            .flat_map(|&share| {
                Choice::all()
                    .iter()
                    .map(move |&c| size(c, share).yearly_growth_bytes.map(shown))
            })
            .collect();
        let mut want = vec![None; 14];
        want[5] = Some("62 MB".to_owned()); // +0.06 GB a year
        want[6] = Some("11.96 GB".to_owned());
        want[12] = Some("30 MB".to_owned()); // +0.03 GB a year
        want[13] = Some("5.86 GB".to_owned());
        assert_eq!(growth, want);
        for share in [1.0, 0.49, 0.0] {
            let everything = size(Choice::KeepEverything, share);
            assert_eq!(everything.yearly_growth_bytes, Some(everything.bytes));
        }
    }

    /// Keep summaries' size after 1 year plus a year of growth is its size after 2 years, which is 2 years' size.
    #[test]
    fn keep_summaries_grows_by_its_rest_tier() {
        let e = size(Choice::KeepSummaries, 1.0);
        let two = size_after(&measured(1.0), Choice::KeepSummaries, 730).unwrap();
        assert!(
            (e.bytes + e.yearly_growth_bytes.unwrap()).abs_diff(two) <= 1,
            "{e:?} {two}"
        );
        assert_eq!(two, size(Choice::TwoYears, 1.0).bytes);
    }

    #[test]
    fn the_size_at_the_anchor_is_the_estimate() {
        for &c in Choice::all() {
            let e = size(c, 0.49);
            assert_eq!(
                size_after(&measured(0.49), c, e.full_after_days),
                Some(e.bytes),
                "{c:?}"
            );
        }
    }

    #[test]
    fn at_any_age_a_longer_choice_never_holds_less() {
        perfy_testkit::check("retention_monotonic", 20_000, |rng, _| {
            let p = Profile {
                raw_bytes_per_day: rng.unit_f64() * 1e9,
                minute_bytes_per_day: rng.unit_f64() * 1e8,
                rest_bytes_per_day: rng.unit_f64() * 1e7,
                overhead: 1.0 + rng.unit_f64(),
                recording_share: rng.unit_f64(),
            };
            let age = i64::try_from(rng.below(3000)).unwrap();
            let sizes: Vec<u64> = Choice::all()
                .iter()
                .map(|&c| size_after(&p, c, age).unwrap_or(0))
                .collect();
            if sizes.windows(2).any(|w| w[0] > w[1]) {
                return Err(format!("{p:?} at {age} days: {sizes:?}"));
            }
            Ok(())
        });
    }

    #[test]
    fn a_value_that_is_not_a_finite_non_negative_number_gives_no_estimate() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, -0.001] {
            for field in 0..5 {
                let mut p = measured(1.0);
                *[
                    &mut p.raw_bytes_per_day,
                    &mut p.minute_bytes_per_day,
                    &mut p.rest_bytes_per_day,
                    &mut p.overhead,
                    &mut p.recording_share,
                ][field] = bad;
                for &c in Choice::all() {
                    assert_eq!(estimate(&p, c), None, "field {field} = {bad}, {c:?}");
                    assert_eq!(size_after(&p, c, 365), None, "field {field} = {bad}, {c:?}");
                }
            }
        }
    }

    #[test]
    fn a_huge_profile_saturates() {
        let p = Profile {
            raw_bytes_per_day: f64::MAX,
            minute_bytes_per_day: f64::MAX,
            rest_bytes_per_day: f64::MAX,
            overhead: f64::MAX,
            recording_share: 1.0,
        };
        for c in [Choice::KeepSummaries, Choice::KeepEverything] {
            let e = estimate(&p, c).unwrap();
            assert_eq!((e.bytes, e.yearly_growth_bytes), (u64::MAX, Some(u64::MAX)));
        }
        assert_eq!(
            size_after(&p, Choice::KeepEverything, i64::MAX),
            Some(u64::MAX)
        );
    }

    #[test]
    fn a_share_above_one_counts_as_one_and_zero_records_nothing() {
        assert_eq!(size(Choice::OneYear, 7.5), size(Choice::OneYear, 1.0));
        for c in [Choice::KeepSummaries, Choice::KeepEverything] {
            let none = size(c, 0.0);
            assert_eq!(
                (none.bytes, none.yearly_growth_bytes, none.full_after_days),
                (0, Some(0), 365)
            );
        }
    }

    #[test]
    fn arbitrary_bits_never_panic() {
        perfy_testkit::check("retention_arbitrary", 100_000, |rng, _| {
            let mut f = || f64::from_bits(rng.next_u64());
            let p = Profile {
                raw_bytes_per_day: f(),
                minute_bytes_per_day: f(),
                rest_bytes_per_day: f(),
                overhead: f(),
                recording_share: f(),
            };
            let choice =
                Choice::all()[usize::try_from(rng.below(Choice::all().len() as u64)).unwrap()];
            let _ = estimate(&p, choice);
            let _ = size_after(&p, choice, i64::from_ne_bytes(rng.next_u64().to_ne_bytes()));
            Ok(())
        });
    }
}
