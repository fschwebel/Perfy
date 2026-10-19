//! One row per quantity (UIR-21, UIR-D11 in DEC-112): where several sources measure one quantity on one entity
//! (Tctl from the Ryzen Master SDK and from SMN through PawnIO, GPU load, temperature and VRAM from ADLX and from
//! PDH or D3DKMT), Now shows one row with the first fresh source of a fixed preference order. The other sources and
//! their values go in the row's hover text ("Board sensors (PawnIO): 74.2 °C", by display name, LA-16); Now shows
//! the preferred source's value with no note. Source comparison (DEC-127) is separate: only sources that measure the same physical quantity are
//! compared (temperatures, VRAM, voltages; never utilisation, whose definitions differ), over 60-second means with
//! a tolerance per quantity (temperatures 3 °C, VRAM 5 % or 64 MiB, voltages 3 %), and only a gap that lasts the
//! whole window is reported, on Sensors & coverage ([`disagreements`]). Candidates pair only on one entity key,
//! never across entities that share a label.
//!
//! History's default charts take one source per quantity from the same table (UIR-21, track H).

use crate::ui::format::FormatProfile;
use crate::ui::model::{Freshness, Model, SeriesInfo, metric_label};

/// How far two sources of one quantity may differ before the row says so.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tolerance {
    /// In the quantity's unit: 2 °C.
    Absolute(f64),
    /// In points of a ratio (0-1): 0.05 is 5 points.
    Points(f64),
    /// Relative to the larger magnitude (`share`: 0.05 is 5 %), and never below `floor` in the quantity's unit
    /// (BC-300): a source's own granularity (ADLX reports whole MiB, PDH the bytes of 4 KiB pages) and the
    /// displayed precision ("3 MiB") make small values differ by a large share without any disagreement.
    Relative { share: f64, floor: f64 },
}

impl Tolerance {
    /// Whether `a` and `b` differ by more than the tolerance; never for a non-finite value.
    pub fn exceeded(self, a: f64, b: f64) -> bool {
        if !a.is_finite() || !b.is_finite() {
            return false;
        }
        let d = (a - b).abs();
        match self {
            Tolerance::Absolute(t) | Tolerance::Points(t) => d > t,
            Tolerance::Relative { share, floor } => d > (share * a.abs().max(b.abs())).max(floor),
        }
    }
}

/// One quantity that several sources measure: its `(metric, source)` candidates in preference order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quantity {
    pub candidates: &'static [(&'static str, &'static str)],
    /// The tolerance of the comparison of the sources; `None` for a quantity whose sources define it differently
    /// (utilisation), which is never compared (DEC-127).
    pub tolerance: Option<Tolerance>,
}

/// The preference table (UIR-21): Tctl from the Ryzen Master SDK, then PawnIO; GPU load, temperature and VRAM in
/// use from ADLX, then PDH or D3DKMT. ADLX's `gpu.temp` is the edge temperature and counts as one quantity with
/// D3DKMT's `gpu.temp`. PDH's `gpu.util.3d` (the busiest 3D engine) is not ADLX's overall load and keeps its own row.
///
/// Tolerances (DEC-127), each above the pair's granularity (BC-300): temperatures 3 °C (Tctl: the SDK in 0.1 °C steps,
/// SMN in 0.125 °C; GPU: ADLX whole degrees, D3DKMT 0.1 °C); VRAM in use 5 % and at least [`VRAM_FLOOR`] (ADLX
/// whole MiB against PDH bytes). GPU load is not compared: ADLX's overall load and PDH's busiest engine are
/// different definitions.
pub const QUANTITIES: [Quantity; 4] = [
    Quantity {
        candidates: &[("cpu.tctl", "rmsdk"), ("cpu.tctl", "pawnio")],
        tolerance: Some(TEMPERATURE),
    },
    Quantity {
        candidates: &[
            ("gpu.util", "adlx"),
            ("gpu.util", "nvml"),
            ("gpu.util", "pdh"),
        ],
        tolerance: None,
    },
    Quantity {
        candidates: &[
            ("gpu.temp", "adlx"),
            ("gpu.temp", "nvml"),
            ("gpu.temp", "d3dkmt"),
        ],
        tolerance: Some(TEMPERATURE),
    },
    Quantity {
        candidates: &[
            ("gpu.vram.used", "adlx"),
            ("gpu.vram.used", "nvml"),
            ("gpu.vram.dedicated", "pdh"),
        ],
        tolerance: Some(Tolerance::Relative {
            share: 0.05,
            floor: VRAM_FLOOR,
        }),
    },
];

/// The tolerance between two sources of a temperature: 3 °C.
pub const TEMPERATURE: Tolerance = Tolerance::Absolute(3.0);

/// The tolerance between two sources of a voltage: 3 %. No voltage has two sources in the catalogue yet; a
/// quantity added for one takes this.
pub const VOLTAGE: Tolerance = Tolerance::Relative {
    share: 0.03,
    floor: 0.0,
};

/// The smallest difference of VRAM in use that counts as two sources disagreeing: 64 MiB, 64 times ADLX's
/// granularity and below 1 % of any current GPU's dedicated memory (8 GiB and more).
pub const VRAM_FLOOR: f64 = 64.0 * 1_048_576.0;

/// The quantity `(metric, source)` belongs to, with its rank in the preference order.
pub fn quantity_of(metric: &str, source: &str) -> Option<(&'static Quantity, usize)> {
    QUANTITIES.iter().find_map(|q| {
        q.candidates
            .iter()
            .position(|(m, s)| *m == metric && *s == source)
            .map(|rank| (q, rank))
    })
}

/// The index of the shown candidate among candidates in preference order, given whether each is fresh: the first
/// fresh one, else the first.
pub fn pick(fresh: &[bool]) -> usize {
    fresh.iter().position(|f| *f).unwrap_or(0)
}

/// The sources of one quantity on one entity, after the choice.
#[derive(Debug, Clone)]
pub struct Resolved<'a> {
    pub quantity: &'static Quantity,
    /// The series shown on the row.
    pub shown: &'a SeriesInfo,
    /// The other candidates present on the entity, in preference order.
    pub others: Vec<&'a SeriesInfo>,
}

impl Resolved<'_> {
    /// The row's label: the shown series' label without the source that tells duplicate captions apart
    /// ("Tctl", "Edge temperature").
    pub fn label(&self) -> String {
        if self.others.is_empty() {
            return self.shown.metric_label.clone();
        }
        metric_label(self.shown.metric(), self.shown.desc.key.source.as_str())
    }

    /// The row's accessible name: `CPU package 0: Tctl`.
    pub fn name(&self) -> String {
        format!("{}: {}", self.shown.entity_label, self.label())
    }
}

/// The quantities of the preference table among `series` (the series of one entity), each resolved; quantities
/// with a single source on the entity are left out. Candidates pair only on one entity key (BC-300): two GPUs of
/// one model share their display label, and Now groups its rows by label.
pub fn resolve<'a>(model: &Model, series: &[&'a SeriesInfo]) -> Vec<Resolved<'a>> {
    let fresh = |s: &SeriesInfo| model.freshness(s.id).is_some_and(Freshness::is_fresh);
    let mut entities: Vec<&str> = Vec::new();
    for s in series {
        if !entities.contains(&s.desc.key.entity.as_str()) {
            entities.push(s.desc.key.entity.as_str());
        }
    }
    let mut out = Vec::new();
    for entity in entities {
        for q in &QUANTITIES {
            let present: Vec<&'a SeriesInfo> = q
                .candidates
                .iter()
                .filter_map(|(m, src)| {
                    series.iter().copied().find(|s| {
                        s.desc.key.entity.as_str() == entity
                            && s.metric() == *m
                            && s.desc.key.source.as_str() == *src
                    })
                })
                .collect();
            if present.len() < 2 {
                continue;
            }
            let flags: Vec<bool> = present.iter().map(|s| fresh(s)).collect();
            let i = pick(&flags);
            let Some(&shown) = present.get(i) else {
                continue;
            };
            let others: Vec<&'a SeriesInfo> = present
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(_, s)| *s)
                .collect();
            out.push(Resolved {
                quantity: q,
                shown,
                others,
            });
        }
    }
    out
}

/// The hover text of a resolved row: the shown source, then each other source with its value or why it has none:
/// "Shown: rmsdk\npawnio: 74.2 °C".
pub fn hover_text(model: &Model, profile: &FormatProfile, r: &Resolved) -> String {
    // LA-16 (LC-16): the sources by the names users recognise ("Ryzen Master SDK"), not the collector's ids.
    let name = |s: &SeriesInfo| crate::ui::source_names::display_name(s.desc.key.source.as_str());
    let mut lines = vec![format!("Shown: {}", name(r.shown))];
    for o in &r.others {
        let value = match (model.last_value(o.id), model.freshness(o.id)) {
            (Some(v), Some(Freshness::Fresh)) => profile.quantity(o.desc.unit, o.metric(), v),
            (Some(v), Some(f)) => format!(
                "{} ({})",
                profile.quantity(o.desc.unit, o.metric(), v),
                f.text()
            ),
            _ => "no value".to_owned(),
        };
        lines.push(format!("{}: {value}", name(o)));
    }
    lines.join("\n")
}

/// A tolerance in words: "3.0 °C", "5 points", "5 % and 64 MiB", "3 %".
pub fn tolerance_text(profile: &FormatProfile, info: &SeriesInfo, tolerance: Tolerance) -> String {
    match tolerance {
        Tolerance::Absolute(t) => profile.quantity(info.desc.unit, info.metric(), t),
        Tolerance::Points(p) => format!("{} points", profile.number(p * 100.0, 0)),
        Tolerance::Relative { share, floor } => {
            let share = crate::ui::format::with_unit(&profile.number(share * 100.0, 0), "%");
            if floor > 0.0 {
                format!(
                    "{share} and {}",
                    profile.quantity(info.desc.unit, info.metric(), floor)
                )
            } else {
                share
            }
        }
    }
}

/// The length of the comparison window: 60 s.
pub const WINDOW_US: i64 = 60_000_000;

/// The window is split in this many parts; the gap must exceed the tolerance in every one of them to count as
/// lasting the whole window.
const PARTS: usize = 6;

/// Two sources of one quantity on one entity whose 60-second means differ by more than the quantity's tolerance
/// in every part of the window (DEC-127).
#[derive(Debug, Clone)]
pub struct Disagreement<'a> {
    pub quantity: &'static Quantity,
    pub tolerance: Tolerance,
    /// The preferred source and its mean over the window.
    pub first: (&'a SeriesInfo, f64),
    /// The other source and its mean over the window.
    pub second: (&'a SeriesInfo, f64),
}

impl Disagreement<'_> {
    /// The name of the quantity on its entity: `CPU package 0: Tctl`.
    pub fn name(&self) -> String {
        format!(
            "{}: {}",
            self.first.0.entity_label,
            metric_label(self.first.0.metric(), self.first.0.desc.key.source.as_str())
        )
    }
}

/// The means of the ring samples in each part of the 60 s that end at `end`, and their mean over the window;
/// `None` unless every part holds a sample.
fn part_means(
    ring: &std::collections::VecDeque<(i64, f64)>,
    end: i64,
) -> Option<([f64; PARTS], f64)> {
    let start = end - WINDOW_US;
    let part_len = WINDOW_US / PARTS as i64;
    let mut sums = [(0.0f64, 0usize); PARTS];
    for &(t, v) in ring.iter().filter(|(t, _)| *t > start && *t <= end) {
        let k = (((t - start - 1) / part_len) as usize).min(PARTS - 1);
        if let Some(slot) = sums.get_mut(k) {
            slot.0 += v;
            slot.1 += 1;
        }
    }
    let mut means = [0.0; PARTS];
    for (m, (sum, n)) in means.iter_mut().zip(sums) {
        if n == 0 {
            return None;
        }
        *m = sum / n as f64;
    }
    let (total, count) = sums
        .iter()
        .fold((0.0, 0usize), |a, b| (a.0 + b.0, a.1 + b.1));
    Some((means, total / count as f64))
}

/// The gaps between two sources of one quantity that last the whole 60 s window before the latest sample
/// (DEC-127): per entity, the preferred source against each other one, over the usable samples of the live rings.
/// Nothing while disconnected, and nothing for a quantity without tolerance (utilisation).
pub fn disagreements(model: &Model) -> Vec<Disagreement<'_>> {
    let Some(end) = model.latest_tick.map(|t| t.micros()) else {
        return Vec::new();
    };
    if !model.live_values_shown() {
        return Vec::new();
    }
    let means = |s: &SeriesInfo| model.live.get(&s.id).and_then(|l| part_means(&l.ring, end));
    let mut entities: Vec<&str> = Vec::new();
    for s in model.series.values() {
        let e = s.desc.key.entity.as_str();
        if !entities.contains(&e) {
            entities.push(e);
        }
    }
    let mut out = Vec::new();
    for entity in entities {
        for q in &QUANTITIES {
            let Some(tolerance) = q.tolerance else {
                continue;
            };
            let present: Vec<&SeriesInfo> = q
                .candidates
                .iter()
                .filter_map(|(m, src)| {
                    model.series.values().find(|s| {
                        s.desc.key.entity.as_str() == entity
                            && s.metric() == *m
                            && s.desc.key.source.as_str() == *src
                    })
                })
                .collect();
            let Some((first, rest)) = present.split_first() else {
                continue;
            };
            let Some((a_parts, a_mean)) = means(first) else {
                continue;
            };
            for second in rest {
                let Some((b_parts, b_mean)) = means(second) else {
                    continue;
                };
                if a_parts
                    .iter()
                    .zip(b_parts)
                    .all(|(a, b)| tolerance.exceeded(*a, b))
                {
                    out.push(Disagreement {
                        quantity: q,
                        tolerance,
                        first: (first, a_mean),
                        second: (second, b_mean),
                    });
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_fresh_source_is_shown() {
        assert_eq!(pick(&[true, true]), 0);
        assert_eq!(pick(&[false, true]), 1);
        assert_eq!(pick(&[false, false]), 0);
        assert_eq!(pick(&[]), 0);
    }

    #[test]
    fn tolerances_follow_the_quantity() {
        assert!(!Tolerance::Absolute(2.0).exceeded(74.0, 75.9));
        assert!(Tolerance::Absolute(2.0).exceeded(74.0, 76.1));
        assert!(!Tolerance::Points(0.05).exceeded(0.70, 0.74));
        assert!(Tolerance::Points(0.05).exceeded(0.70, 0.76));
        let relative = Tolerance::Relative {
            share: 0.05,
            floor: 0.0,
        };
        assert!(!relative.exceeded(100.0, 104.0));
        assert!(relative.exceeded(100.0, 106.0));
        assert!(!Tolerance::Absolute(2.0).exceeded(f64::NAN, 90.0));
    }

    /// One VRAM-in-use series of `source` on the GPU `instance`: `value` every second for 61 s, the last tick
    /// being the model's latest; the value of second `s` is `value(s)`.
    fn vram(
        model: &mut Model,
        id: u32,
        instance: &str,
        (metric, source): (&str, &str),
        value: impl Fn(i64) -> f64,
    ) {
        use perfy_model::identity::{
            EntityKey, MetricName, SeriesDesc, SeriesId, SeriesKey, SeriesKind, SourceName,
        };
        let entity = EntityKey::gpu(instance).expect("entity");
        let info = SeriesInfo {
            id: SeriesId(id),
            domain: crate::ui::model::Domain::Gpu,
            metric_label: metric_label(metric, source),
            entity_label: "GPU 1002:13C0".to_owned(),
            desc: SeriesDesc {
                key: SeriesKey {
                    metric: MetricName::new(metric).expect("metric"),
                    entity,
                    source: SourceName::new(source).expect("source"),
                },
                unit: perfy_model::units::Unit::Byte,
                kind: SeriesKind::Gauge,
                resolution: perfy_model::units::Resolution::new(1_048_576.0).expect("lsb"),
                counter_bits: None,
            },
        };
        model.series.insert(info.id, info);
        let ring = (1..=61).map(|s| (s * 1_000_000, value(s))).collect();
        model.live.insert(
            SeriesId(id),
            crate::ui::model::Live {
                last: Some((
                    perfy_model::time::Timestamp::from_micros(61_000_000),
                    Some(value(61)),
                    perfy_model::frame::SampleFlags::NONE,
                )),
                ring,
                ..Default::default()
            },
        );
        model.latest_tick = Some(perfy_model::time::Timestamp::from_micros(61_000_000));
    }

    const ADLX: (&str, &str) = ("gpu.vram.used", "adlx");
    const PDH: (&str, &str) = ("gpu.vram.dedicated", "pdh");
    const IGPU: &str = r"PCI\VEN_1002&DEV_13C0&SUBSYS_00000000&REV_00\4&1&0&0041";

    /// BC-300: the integrated GPU's VRAM in use as 0.1.143 read it (ADLX 3 MiB, PDH 3 526 656 B,
    /// 861 pages of 4 KiB, both shown as "3 MiB") is not a disagreement; the discrete GPU's (13 004 MiB against
    /// 13 005 MiB) neither; ADLX 10.8 GiB against PDH 1.3 GiB is (DEC-127: 5 % or 64 MiB).
    #[test]
    fn vram_sources_differ_only_beyond_their_tolerance() {
        for (adlx, pdh, differ) in [
            (3_145_728.0, 3_526_656.0, false),
            (3_145_728.0, 3_145_728.0, false),
            (13_635_682_304.0, 13_636_730_880.0, false),
            (3_145_728.0, 3_145_728.0 + VRAM_FLOOR + 1.0, true),
            (11_596_411_699.2, 1_395_864_371.2, true),
        ] {
            let mut model = Model::default();
            vram(&mut model, 1, IGPU, ADLX, |_| adlx);
            vram(&mut model, 2, IGPU, PDH, |_| pdh);
            assert_eq!(
                disagreements(&model).len(),
                usize::from(differ),
                "{adlx} {pdh}"
            );
        }
    }

    /// DEC-127: only a gap that lasts the whole 60 s window is reported, with the window's means of both sources.
    #[test]
    fn a_gap_is_reported_only_when_it_lasts_the_whole_window() {
        let gib = 1_073_741_824.0;
        let mut model = Model::default();
        vram(&mut model, 1, IGPU, ADLX, |_| 4.0 * gib);
        vram(&mut model, 2, IGPU, PDH, |s| {
            if s > 41 { 8.0 * gib } else { 4.0 * gib }
        });
        assert!(disagreements(&model).is_empty(), "a gap of the last 20 s");
        vram(&mut model, 2, IGPU, PDH, |_| 8.0 * gib);
        let found = disagreements(&model);
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].first.1, found[0].second.1),
            (4.0 * gib, 8.0 * gib)
        );
        assert_eq!(found[0].first.0.desc.key.source.as_str(), "adlx");
        assert_eq!(found[0].second.0.desc.key.source.as_str(), "pdh");
    }

    /// DEC-127: utilisation is never compared (ADLX's overall load and PDH's busiest engine are different
    /// definitions), and the tolerances are 3 °C, 5 % or 64 MiB, and 3 %.
    #[test]
    fn utilisation_is_not_compared_and_the_tolerances_follow_the_quantity() {
        let (util, _) = quantity_of("gpu.util", "adlx").expect("GPU load");
        assert_eq!(util.tolerance, None);
        let mut model = Model::default();
        vram(&mut model, 1, IGPU, ("gpu.util", "adlx"), |_| 0.1);
        vram(&mut model, 2, IGPU, ("gpu.util", "pdh"), |_| 0.9);
        assert!(
            disagreements(&model).is_empty(),
            "GPU load is never compared"
        );
        let (tctl, _) = quantity_of("cpu.tctl", "rmsdk").expect("Tctl");
        assert_eq!(tctl.tolerance, Some(Tolerance::Absolute(3.0)));
        let (temp, _) = quantity_of("gpu.temp", "d3dkmt").expect("GPU temperature");
        assert_eq!(temp.tolerance, Some(TEMPERATURE));
        assert!(!TEMPERATURE.exceeded(70.0, 72.9) && TEMPERATURE.exceeded(70.0, 73.1));
        assert!(!VOLTAGE.exceeded(1.20, 1.23) && VOLTAGE.exceeded(1.20, 1.25));
        let (vram, _) = quantity_of("gpu.vram.used", "adlx").expect("VRAM");
        assert_eq!(
            vram.tolerance,
            Some(Tolerance::Relative {
                share: 0.05,
                floor: 64.0 * 1_048_576.0
            })
        );
    }

    /// BC-300: two GPUs of one model share their label; each one's ADLX value pairs with its own PDH value, not
    /// with the first PDH series of the label.
    #[test]
    fn sources_pair_on_one_entity_only() {
        let other = r"PCI\VEN_1002&DEV_13C0&SUBSYS_00000000&REV_00\4&1&0&0042";
        let mut model = Model::default();
        vram(&mut model, 1, IGPU, PDH, |_| 8_000_000_000.0);
        vram(&mut model, 2, other, PDH, |_| 3_145_728.0);
        vram(&mut model, 3, IGPU, ADLX, |_| 8_000_000_000.0);
        vram(&mut model, 4, other, ADLX, |_| 3_145_728.0);
        assert!(disagreements(&model).is_empty());
        let series: Vec<&SeriesInfo> = model.series.values().collect();
        for r in resolve(&model, &series) {
            assert_eq!(r.others.len(), 1);
            assert_eq!(r.others[0].desc.key.entity, r.shown.desc.key.entity);
        }
    }

    #[test]
    fn preferences_name_catalogue_rows() {
        for q in QUANTITIES {
            for (metric, source) in q.candidates {
                assert!(
                    perfy_model::metrics::METRICS
                        .iter()
                        .any(|m| m.metric == *metric && m.source == *source),
                    "{metric} {source}"
                );
            }
        }
        assert_eq!(quantity_of("cpu.tctl", "pawnio").map(|(_, r)| r), Some(1));
        assert!(quantity_of("gpu.util.3d", "pdh").is_none());
    }
}
