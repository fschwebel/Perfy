//! Native providers, one module per source domain (docs/design/sensors.md sections 3-7). Each module exposes a
//! `factory` function of type `crate::provider::Factory`.
//!
//! Shared here: series descriptions with the resolutions of docs/design/storage.md section 9, the per-tick slot
//! table that gives every described series exactly one entry per tick, and the mapping of `perfy-win` errors to
//! provider errors.

pub mod battery;
pub mod cpu;
pub mod disk;
pub mod disk_fill;
pub mod disk_health;
pub mod gpu;
pub mod gpu_engine;
pub mod gpu_settle;
pub mod memory;
pub mod net;
pub mod power;
pub mod power_mode;
pub mod process;
pub mod process_gpu;
pub mod replay;
pub mod self_cost;
pub mod thermal_zone;

use crate::provider::{FrameWriter, ProviderError};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, MetricName, SeriesDesc, SeriesKey, SeriesKind, SourceName};
use perfy_model::status::ReasonCode;
use perfy_model::units::{Resolution, Unit};

/// Resolutions of docs/design/storage.md section 9, in the series unit.
pub mod res {
    /// Utilisation 0.1 % (unit Ratio, so 0.001).
    pub const RATIO: f64 = 1e-3;
    /// Clock 1 MHz (unit Hertz).
    pub const CLOCK_HZ: f64 = 1e6;
    /// Power 0.1 W.
    pub const POWER_W: f64 = 0.1;
    /// Energy deltas 1 mJ.
    pub const ENERGY_J: f64 = 1e-3;
    /// Memory 1 MiB (unit Byte).
    pub const MEMORY_B: f64 = 1_048_576.0;
    /// Event rates (page faults, pages input): 1 per second. Not in the table; a rate below 1/s carries no
    /// analysis value.
    pub const RATE: f64 = 1.0;
    /// Durations in seconds (standby cache lifetime): 1 s.
    pub const SECOND: f64 = 1.0;
    /// States and counts: 1.
    pub const STATE: f64 = 1.0;
}

/// Builds one series description; the names are constants, so an error is a programming error, reported as
/// `Unavailable{NotSupported}` instead of a panic.
pub(crate) fn desc(
    metric: &str,
    entity: EntityKey,
    source: &str,
    unit: Unit,
    kind: SeriesKind,
    resolution: f64,
) -> Result<SeriesDesc, ProviderError> {
    let bad = |what: &str| ProviderError::Unavailable {
        reason: ReasonCode::NotSupported,
        detail: format!("invalid series description ({what}): {metric}"),
    };
    Ok(SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new(metric).map_err(|_| bad("metric"))?,
            entity,
            source: SourceName::new(source).map_err(|_| bad("source"))?,
        },
        unit,
        kind,
        resolution: Resolution::new(resolution).ok_or_else(|| bad("resolution"))?,
        counter_bits: None,
    })
}

/// A wrapper error at construction: access denied means the account lacks a right (for PDH from a service,
/// Performance Monitor Users membership), anything else that the source does not work here.
pub(crate) fn unavailable(what: &str, e: &perfy_win::Error) -> ProviderError {
    ProviderError::Unavailable {
        reason: if e.is_access_denied() {
            ReasonCode::NeedsElevation
        } else {
            ReasonCode::NotSupported
        },
        detail: format!("{what}: {e}"),
    }
}

/// One entry per described series for the current tick. Series left unset are written as invalid with the
/// fallback flags, so a frame always covers every series exactly once.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Slots {
    slots: Vec<Option<(Option<f64>, SampleFlags)>>,
}

impl Slots {
    pub(crate) fn new(len: usize) -> Slots {
        Slots {
            slots: vec![None; len],
        }
    }

    pub(crate) fn put(&mut self, index: usize, value: f64) {
        self.put_flagged(index, value, SampleFlags::NONE);
    }

    /// A finite value is stored; NaN or infinity is nonsense, not a failed read: an invalid IMPLAUSIBLE entry
    /// (DEC-125; the runtime's plausibility check flags finite values outside the metric's range).
    pub(crate) fn put_flagged(&mut self, index: usize, value: f64, flags: SampleFlags) {
        if let Some(slot) = self.slots.get_mut(index) {
            *slot = if value.is_finite() {
                Some((Some(value), flags))
            } else {
                Some((None, flags.with(SampleFlags::IMPLAUSIBLE)))
            };
        }
    }

    pub(crate) fn invalid(&mut self, index: usize, flags: SampleFlags) {
        if let Some(slot) = self.slots.get_mut(index) {
            *slot = Some((None, flags));
        }
    }

    /// The value, or `None` when the slot is unset or invalid.
    #[cfg(test)]
    pub(crate) fn value(&self, index: usize) -> Option<f64> {
        self.slots
            .get(index)
            .copied()
            .flatten()
            .and_then(|(v, _)| v)
    }

    /// Writes every slot in index order; unset slots become invalid with `fallback`.
    pub(crate) fn write(&self, out: &mut FrameWriter, fallback: SampleFlags) {
        for (i, slot) in self.slots.iter().enumerate() {
            match slot {
                Some((Some(v), flags)) => out.put_flagged(i, *v, *flags),
                Some((None, flags)) => out.invalid(i, *flags),
                None => out.invalid(i, fallback),
            }
        }
    }
}

/// A percentage as a ratio clamped to 0..=1; a value outside that range (PDH rounding with
/// `PDH_FMT_NOCAP100`) is clamped and flagged CLAMPED.
pub(crate) fn percent_to_unit_ratio(percent: f64) -> (f64, SampleFlags) {
    let r = percent / 100.0;
    if r < 0.0 {
        (0.0, SampleFlags::CLAMPED)
    } else if r > 1.0 {
        (1.0, SampleFlags::CLAMPED)
    } else {
        (r, SampleFlags::NONE)
    }
}

/// Whether an enumeration `found` an entity that is not `described` (BC-460). A provider whose enumeration finds
/// one rebuilds its set and asks the runtime to describe again (`description_changed`) instead of waiting for a
/// device notification, which can come before the entity is visible or not at all.
pub(crate) fn adds_entity<'a>(
    described: &[EntityKey],
    found: impl IntoIterator<Item = &'a EntityKey>,
) -> bool {
    found.into_iter().any(|f| !described.contains(f))
}

/// Sum of the values, or `None` if the list is empty or any value is missing.
pub(crate) fn sum_all(values: impl IntoIterator<Item = Option<f64>>) -> Option<f64> {
    let mut sum = 0.0;
    let mut n = 0u32;
    for v in values {
        sum += v?;
        n += 1;
    }
    (n > 0).then_some(sum)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Item 259 (P-F16): the wall time of one `sample()` of each provider that reads PDH arrays, median and 90th
    /// percentile of 30 samples 200 ms apart after a first one. Prints a table; slow tier. Run with
    /// `--cargo-profile release`.
    #[test]
    fn slow_bench_pdh_providers_per_sample() {
        use crate::provider::{Provider, TickCtx};
        fn time_ms(mut sample: impl FnMut()) -> (f64, f64) {
            sample();
            let mut t: Vec<f64> = (0..30)
                .map(|_| {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    let start = std::time::Instant::now();
                    sample();
                    start.elapsed().as_secs_f64() * 1e3
                })
                .collect();
            t.sort_by(f64::total_cmp);
            (t[15], t[27])
        }
        let ctx = TickCtx {
            tick: perfy_model::time::Timestamp::from_secs(1),
            qpc: perfy_model::time::QpcInstant(0),
            qpc_frequency: perfy_win::clock::qpc_frequency(),
        };
        let mut out = FrameWriter::new();
        let providers: [(&str, Option<Box<dyn Provider>>); 4] = [
            (
                "cpu",
                cpu::CpuProvider::new().ok().map(|p| Box::new(p) as _),
            ),
            (
                "memory",
                memory::MemoryProvider::new().ok().map(|p| Box::new(p) as _),
            ),
            ("disk", disk::DiskPdh::new().ok().map(|p| Box::new(p) as _)),
            ("gpu", gpu::GpuPdh::new().ok().map(|p| Box::new(p) as _)),
        ];
        for (name, p) in providers {
            let Some(mut p) = p else {
                println!("{name:<12} not started");
                continue;
            };
            let (median, p90) = time_ms(|| {
                out.clear();
                let _ = p.sample(&ctx, &mut out);
            });
            println!("{name:<12} {median:>7.3} ms median, {p90:>7.3} ms p90 per sample");
        }
        if let Some(mut p) = process_gpu::ProcessGpu::new() {
            let (median, p90) = time_ms(|| {
                std::hint::black_box(p.sample());
            });
            println!("process_gpu  {median:>7.3} ms median, {p90:>7.3} ms p90 per sample");
        }
    }

    #[test]
    fn unset_slots_are_written_as_invalid_with_the_fallback() {
        let mut s = Slots::new(4);
        s.put(0, 1.0);
        s.invalid(2, SampleFlags::RESET);
        s.put_flagged(3, 0.5, SampleFlags::CLAMPED);
        let mut w = FrameWriter::new();
        s.write(&mut w, SampleFlags::SOURCE_ERROR);
        assert_eq!(
            w.entries(),
            [
                (0, Some(1.0), SampleFlags::NONE),
                (1, None, SampleFlags::SOURCE_ERROR),
                (2, None, SampleFlags::RESET),
                (3, Some(0.5), SampleFlags::CLAMPED),
            ]
        );
    }

    #[test]
    fn a_non_finite_value_becomes_an_invalid_implausible_entry() {
        let mut s = Slots::new(1);
        s.put(0, f64::NAN);
        assert_eq!(s.value(0), None);
        let mut w = FrameWriter::new();
        s.write(&mut w, SampleFlags::NONE);
        assert_eq!(w.entries(), [(0, None, SampleFlags::IMPLAUSIBLE)]);
    }

    #[test]
    fn percentages_outside_0_100_are_clamped_and_flagged() {
        assert_eq!(percent_to_unit_ratio(42.0), (0.42, SampleFlags::NONE));
        assert_eq!(percent_to_unit_ratio(100.4), (1.0, SampleFlags::CLAMPED));
        assert_eq!(percent_to_unit_ratio(-0.1), (0.0, SampleFlags::CLAMPED));
    }

    /// Regression (BC-460): an entity found by a periodic enumeration but not described is reported, so the
    /// provider describes it without waiting for a device change; the same set in another order, or a smaller
    /// one, is not.
    #[test]
    fn an_enumeration_adds_only_entities_not_described() {
        let a = EntityKey::disk("a", "1").unwrap();
        let b = EntityKey::disk("b", "2").unwrap();
        let described = [a.clone(), b.clone()];
        assert!(!adds_entity(&described, [&b, &a]));
        assert!(!adds_entity(&described, [&a]));
        assert!(!adds_entity(&described, []));
        let c = EntityKey::disk("c", "3").unwrap();
        assert!(adds_entity(&described, [&a, &c]));
        assert!(adds_entity(&[], [&c]));
    }

    #[test]
    fn aggregates_need_every_value() {
        assert_eq!(sum_all([Some(1.0), Some(3.0)]), Some(4.0));
        assert_eq!(sum_all([None, Some(3.0)]), None);
        assert_eq!(sum_all([]), None);
    }

    #[test]
    fn descriptions_reject_bad_names_and_resolutions() {
        let d = |metric: &str, source: &str, lsb: f64| {
            desc(
                metric,
                EntityKey::system(),
                source,
                Unit::Ratio,
                SeriesKind::Gauge,
                lsb,
            )
        };
        assert!(d("cpu.busy", "pdh-cpu", res::RATIO).is_ok());
        assert!(d("Cpu.Busy", "pdh-cpu", res::RATIO).is_err());
        assert!(d("cpu.busy", "PDH", res::RATIO).is_err());
        assert!(d("cpu.busy", "pdh-cpu", 0.0).is_err());
    }
}
