//! The IntelMSR lane of the PawnIO helper (cpu-support.md §4.2, §4.3 and §4.5, item CS-B3): on a `GenuineIntel` CPU,
//! read-only MSR reads of the seven allow-listed addresses ([`IntelMsr`]), decoded by
//! `perfy_model::board::intel_msr` and sent as the board groups `IntelPackage`, `IntelCoreTemperature` and
//! `IntelCoreVoltage`.
//!
//! - Gating: the lane exists only on `GenuineIntel`. Family 6 models 97h, 9Ah (Alder Lake), B7h, BAh, BFh (Raptor
//!   Lake), C5h and C6h (Arrow Lake) *(model numbers unverified)* get the seven MSRs; any other model gets the
//!   architectural ones (0x19C, 0x1B1, 0x198) only (`ModelNotChecked`, untested). 0x19C needs CPUID.06H:EAX[0]
//!   (digital thermal sensor), 0x1B1 CPUID.06H:EAX[6] (package thermal management); the power-limitation bits are
//!   used only with CPUID.06H:EAX[4] (power limit notification).
//! - The IntelMSR module has no pin yet (`Module::IntelMsr`): the helper never loads it, so the lane's device stays
//!   absent (`NotPinned`) and it makes no call. Everything below is exercised with the fake module of the tests.
//! - No bus mutex: an MSR read has no index or data register shared with other tools (DEC-107); the calls go
//!   through a [`Session`] without a bus, which refuses every call that needs one.
//! - Per-core reads: `ioctl_read_msr` has no CPU argument and runs on the calling thread *(likely; T5)*. For each
//!   core (rank order: by lowest logical processor, `perfy_win::affinity::core_first_lps`), the helper pins its
//!   thread to the core's first logical processor, checks the processor it runs on before and after the reads,
//!   and discards the core's values when either differs (the core's inputs are absent: SOURCE_ERROR in the
//!   collector). The affinity is restored after the cores, on every path. A core whose reads take more than
//!   [`SLOW_READ`] twice in a row is skipped for [`SLOW_SKIP`].
//! - Failure per MSR, and per core for the per-core MSRs (0x19C, 0x198): a read the module refuses (for example a
//!   general-protection fault on an MSR the model lacks, or a transient error) leaves that value absent; after
//!   [`FAIL_LIMIT`] failed reads in a row the MSR (on that core) is held back for [`FAIL_RETRY`], then read once
//!   again, and a read that succeeds clears it (N3B-F06). The other MSRs and cores continue (AGENTS.md §15). The
//!   MSRs whose last read failed at the start (or a `Resume`) are named on a line after the devices line
//!   (`msr failed=<count>:<addresses>`, [`IntelLane::failures`]). Only a fatal error (a call the helper may not
//!   make, the call budget) ends the cycle.
//! - Cadence: the package and per-core status every [`MSR_PERIOD`]; 0x1A2, 0x606 and 0x610 every [`SLOW_PERIOD`]
//!   (they change only through firmware or tuning tools), their last values sent every second.

use super::pawnio_calls::{Call, IntelMsr};
use super::pawnio_helper::{CallError, Device, Exec, Session};
use perfy_model::board::intel_msr as msr;
use perfy_win::affinity::Lp;
use perfy_wire::broker::{BOARD_VALUES, BoardGroup, BoardSample};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// The package and per-core cycle.
pub const MSR_PERIOD: Duration = Duration::from_secs(1);
/// The cycle of the target, unit and power-limit MSRs.
pub const SLOW_PERIOD: Duration = Duration::from_secs(10);
/// A core's reads longer than this, twice in a row, skip the core for [`SLOW_SKIP`].
pub const SLOW_READ: Duration = Duration::from_millis(5);
pub const SLOW_SKIP: Duration = Duration::from_secs(60);
/// Failed reads in a row after which an MSR (on one core, for the per-core MSRs) is held back for [`FAIL_RETRY`].
pub const FAIL_LIMIT: u8 = 3;
/// How long a failing MSR is held back before it is read again.
pub const FAIL_RETRY: Duration = Duration::from_secs(60);

/// Pins the reading thread to one logical processor at a time (production: [`ThreadPinning`]; tests: a fake that
/// moves the fake module's "current processor").
pub trait Pinning {
    /// Pins the calling thread to `lp`.
    fn pin(&mut self, lp: Lp) -> Result<(), String>;
    /// The logical processor the calling thread runs on now.
    fn current(&mut self) -> Option<Lp>;
    /// Restores the affinity the thread had before the first pin since the last restore.
    fn restore(&mut self) -> Result<(), String>;
}

/// The production pinning: the helper's own thread, through `perfy_win::affinity`.
#[derive(Debug, Default)]
pub struct ThreadPinning {
    saved: Option<perfy_win::affinity::Affinity>,
}

impl Pinning for ThreadPinning {
    fn pin(&mut self, lp: Lp) -> Result<(), String> {
        let previous = perfy_win::affinity::pin_thread(lp).map_err(|e| e.to_string())?;
        if self.saved.is_none() {
            self.saved = Some(previous);
        }
        Ok(())
    }

    fn current(&mut self) -> Option<Lp> {
        perfy_win::affinity::current_processor()
    }

    fn restore(&mut self) -> Result<(), String> {
        match self.saved.take() {
            Some(a) => perfy_win::affinity::set_thread_affinity(a)
                .map(|_| ())
                .map_err(|e| e.to_string()),
            None => Ok(()),
        }
    }
}

/// The CPUID leaf 6 EAX bits that gate the thermal MSRs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ThermalFeatures {
    /// Bit 0: digital thermal sensor (`IA32_THERM_STATUS`).
    pub dts: bool,
    /// Bit 4: power limit notification (the power-limitation status bits).
    pub pln: bool,
    /// Bit 6: package thermal management (`IA32_PACKAGE_THERM_STATUS`).
    pub ptm: bool,
}

impl ThermalFeatures {
    pub fn from_eax(eax: u32) -> ThermalFeatures {
        ThermalFeatures {
            dts: eax & 1 != 0,
            pln: eax & (1 << 4) != 0,
            ptm: eax & (1 << 6) != 0,
        }
    }

    /// This CPU's bits (none when leaf 6 does not exist). CPUID is an unprivileged instruction.
    pub fn read() -> ThermalFeatures {
        if std::arch::x86_64::__cpuid(0).eax < 6 {
            return ThermalFeatures::default();
        }
        ThermalFeatures::from_eax(std::arch::x86_64::__cpuid(6).eax)
    }
}

/// Whether Perfy reads all seven MSRs on this model (cpu-support.md §4.2 model list).
pub fn model_listed(family: u32, model: u32) -> bool {
    family == 6 && matches!(model, 0x97 | 0x9A | 0xB7 | 0xBA | 0xBF | 0xC5 | 0xC6)
}

/// The MSRs read on a CPU: a listed model gets the seven, any other the architectural ones; 0x19C and 0x1B1 each
/// behind its CPUID bit.
pub fn msrs_for(listed: bool, f: ThermalFeatures) -> Vec<IntelMsr> {
    IntelMsr::ALL
        .into_iter()
        .filter(|m| match m {
            IntelMsr::ThermStatus => f.dts,
            IntelMsr::PackageThermStatus => f.ptm,
            IntelMsr::PerfStatus => true,
            IntelMsr::TemperatureTarget
            | IntelMsr::RaplPowerUnit
            | IntelMsr::PkgPowerLimit
            | IntelMsr::PerfLimitReasons => listed,
        })
        .collect()
}

/// What the lane knows of the CPU before detection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntelConfig {
    pub family: u32,
    pub model: u32,
    pub features: ThermalFeatures,
    /// The first logical processor of each core, in core-rank order.
    pub cores: Vec<Lp>,
}

impl IntelConfig {
    /// This machine's values (CPUID and the processor topology; no topology gives no core).
    pub fn read(family: u32, model: u32) -> IntelConfig {
        IntelConfig {
            family,
            model,
            features: ThermalFeatures::read(),
            cores: perfy_win::cpu::topology()
                .map(|t| perfy_win::affinity::core_first_lps(&t))
                .unwrap_or_default(),
        }
    }
}

/// Whether `m` is read per core (on each core's first logical processor) or once for the package.
fn per_core(m: IntelMsr) -> bool {
    matches!(m, IntelMsr::ThermStatus | IntelMsr::PerfStatus)
}

/// The failed reads of one MSR (on one core for the per-core MSRs) since its last read that succeeded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failing {
    /// Failed reads in a row.
    pub failures: u8,
    /// Not read before this time: set after [`FAIL_LIMIT`] failed reads in a row, and after each failed read
    /// once held back.
    pub until: Option<Instant>,
    /// The module's error of the last failed read.
    pub error: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Slow {
    strikes: u8,
    until: Option<Instant>,
}

/// The detected Intel CPU and what the lane keeps between cycles.
#[derive(Debug, Clone, PartialEq)]
pub struct IntelCpu {
    pub listed: bool,
    pub pln: bool,
    /// Cores read, in rank order (at most [`BOARD_VALUES`]).
    pub cores: Vec<Lp>,
    /// Cores beyond [`BOARD_VALUES`], never read.
    pub beyond: usize,
    /// The MSRs read on this CPU (model list and CPUID bits).
    pub msrs: Vec<IntelMsr>,
    /// The MSRs whose last read failed, by MSR and core rank (`None` for a package MSR).
    pub failing: BTreeMap<(IntelMsr, Option<usize>), Failing>,
    /// Per-core reads discarded because the thread was not on the core's logical processor.
    pub discarded: u64,
    /// Times a core was put on hold for [`SLOW_SKIP`].
    pub held_back: u64,
    slow: Vec<Slow>,
    last_slow: Option<Instant>,
    target: Option<msr::TemperatureTarget>,
    unit: Option<msr::PowerUnit>,
    limit: Option<msr::PowerLimit>,
}

impl IntelCpu {
    pub fn new(c: &IntelConfig) -> IntelCpu {
        let listed = model_listed(c.family, c.model);
        let cores: Vec<Lp> = c.cores.iter().copied().take(BOARD_VALUES).collect();
        IntelCpu {
            listed,
            pln: c.features.pln,
            beyond: c.cores.len().saturating_sub(cores.len()),
            slow: vec![Slow::default(); cores.len()],
            cores,
            msrs: msrs_for(listed, c.features),
            failing: BTreeMap::new(),
            discarded: 0,
            held_back: 0,
            last_slow: None,
            target: None,
            unit: None,
            limit: None,
        }
    }

    /// Whether `m` is read on this CPU at all (failing or not).
    fn has(&self, m: IntelMsr) -> bool {
        self.msrs.contains(&m)
    }

    /// The key of `m` on core `rank`: the rank for a per-core MSR, none for a package MSR.
    fn key(m: IntelMsr, rank: usize) -> (IntelMsr, Option<usize>) {
        (m, per_core(m).then_some(rank))
    }

    /// Whether `m` (on core `rank` for a per-core MSR) is read at `now`: read on this CPU and not held back.
    fn readable(&self, m: IntelMsr, rank: usize, now: Instant) -> bool {
        self.has(m)
            && self
                .failing
                .get(&IntelCpu::key(m, rank))
                .is_none_or(|f| f.until.is_none_or(|u| now >= u))
    }

    /// A failed read at `now`: held back for [`FAIL_RETRY`] from the [`FAIL_LIMIT`]-th failure in a row.
    fn failed(&mut self, m: IntelMsr, rank: usize, error: String, now: Instant) {
        let f = self
            .failing
            .entry(IntelCpu::key(m, rank))
            .or_insert(Failing {
                failures: 0,
                until: None,
                error: String::new(),
            });
        f.failures = f.failures.saturating_add(1);
        f.error = error;
        if f.failures >= FAIL_LIMIT {
            f.until = now.checked_add(FAIL_RETRY);
        }
    }

    /// A read that succeeded: the MSR (on that core) is no longer failing.
    fn succeeded(&mut self, m: IntelMsr, rank: usize) {
        self.failing.remove(&IntelCpu::key(m, rank));
    }

    /// The MSRs whose last read failed (on any core), in address order.
    pub fn failed_msrs(&self) -> Vec<IntelMsr> {
        let mut v: Vec<IntelMsr> = self.failing.keys().map(|(m, _)| *m).collect();
        v.sort_by_key(|m| m.address());
        v.dedup();
        v
    }

    /// The most calls one cycle makes: three slow MSRs, two package MSRs, two per core.
    fn max_calls(&self) -> u32 {
        u32::try_from(self.cores.len())
            .unwrap_or(u32::MAX)
            .saturating_mul(2)
            .saturating_add(5)
    }
}

/// The lane: present on `GenuineIntel` CPUs only.
pub struct IntelLane {
    pub pinning: Box<dyn Pinning>,
    pub config: IntelConfig,
    /// Whether an IntelMSR executor exists (the module is pinned and loaded): never in production yet.
    pub loaded: bool,
    pub device: Device<IntelCpu>,
}

impl IntelLane {
    pub fn new(pinning: Box<dyn Pinning>, config: IntelConfig, loaded: bool) -> IntelLane {
        IntelLane {
            pinning,
            config,
            loaded,
            device: Device::Unknown,
        }
    }

    /// Detection (at the start and on `Resume`): no call; the first cycle finds which MSRs answer.
    pub fn detect(&mut self) {
        self.device = if !self.loaded {
            Device::Absent("NotPinned: the IntelMSR module has no pin and is not loaded".to_owned())
        } else if self.config.cores.is_empty() {
            Device::Absent("no core in the processor topology".to_owned())
        } else {
            Device::Present(IntelCpu::new(&self.config))
        };
    }

    /// The lane's part of the devices line: ` msr=<cores>` (`+<n>` cores beyond the record), `none` or `?`.
    pub fn evidence(&self) -> String {
        match &self.device {
            Device::Present(c) if c.beyond > 0 => format!(" msr={}+{}", c.cores.len(), c.beyond),
            Device::Present(c) => format!(" msr={}", c.cores.len()),
            Device::Absent(_) => " msr=none".to_owned(),
            Device::Unknown => " msr=?".to_owned(),
        }
    }

    /// The line that follows the devices line when the last read of an MSR failed on any core (N3B-F06):
    /// `msr failed=<count>:<addresses>` (hexadecimal, in address order; at most 41 characters, within a status
    /// detail's 64, which the devices line alone nearly fills on an Intel board); `None` when nothing failed.
    pub fn failures(&self) -> Option<String> {
        let Device::Present(c) = &self.device else {
            return None;
        };
        let failed = c.failed_msrs();
        if failed.is_empty() {
            return None;
        }
        let names: Vec<String> = failed
            .iter()
            .map(|m| format!("{:X}", m.address()))
            .collect();
        Some(format!("msr failed={}:{}", failed.len(), names.join(",")))
    }
}

/// One read of `m` (on core `rank`'s processor for a per-core MSR; `rank` is ignored for a package MSR) at `now`:
/// `None` without a call when the MSR is not read on this CPU or is held back; a module error counts as a failed
/// read (`None`); a fatal error is returned.
fn read<E: Exec>(
    s: &mut Session<'_, E>,
    cpu: &mut IntelCpu,
    m: IntelMsr,
    rank: usize,
    now: Instant,
) -> Result<Option<u64>, CallError> {
    if !cpu.readable(m, rank, now) {
        return Ok(None);
    }
    match s.call(Call::ReadMsr(m)) {
        Ok(out) => {
            cpu.succeeded(m, rank);
            Ok(out.first().copied())
        }
        Err(e) if e.fatal => Err(e),
        Err(e) => {
            cpu.failed(m, rank, e.detail, now);
            Ok(None)
        }
    }
}

/// The per-core values of one cycle, by rank.
struct PerCore {
    status: Vec<Option<msr::ThermStatus>>,
    vid: Vec<Option<f32>>,
}

/// The per-core reads (the caller restores the affinity).
fn read_cores<E: Exec>(
    s: &mut Session<'_, E>,
    pin: &mut dyn Pinning,
    cpu: &mut IntelCpu,
    start: Instant,
    now: &dyn Fn() -> Instant,
) -> Result<PerCore, CallError> {
    let n = cpu.cores.len();
    let mut out = PerCore {
        status: vec![None; n],
        vid: vec![None; n],
    };
    for rank in 0..n {
        // Neither per-core MSR is read on this core now (not on this CPU, or held back): no pin.
        if !cpu.readable(IntelMsr::ThermStatus, rank, start)
            && !cpu.readable(IntelMsr::PerfStatus, rank, start)
        {
            continue;
        }
        let (Some(&lp), Some(&slow)) = (cpu.cores.get(rank), cpu.slow.get(rank)) else {
            continue;
        };
        if slow.until.is_some_and(|u| start < u) {
            continue;
        }
        if pin.pin(lp).is_err() || pin.current() != Some(lp) {
            cpu.discarded = cpu.discarded.saturating_add(1);
            continue;
        }
        let t0 = now();
        let status = read(s, cpu, IntelMsr::ThermStatus, rank, start)?;
        let vid = read(s, cpu, IntelMsr::PerfStatus, rank, start)?;
        let took = now().saturating_duration_since(t0);
        let moved = pin.current() != Some(lp);
        if let Some(sl) = cpu.slow.get_mut(rank) {
            if took > SLOW_READ {
                sl.strikes = sl.strikes.saturating_add(1);
                if sl.strikes >= 2 {
                    *sl = Slow {
                        strikes: 0,
                        until: Some(start + SLOW_SKIP),
                    };
                    cpu.held_back = cpu.held_back.saturating_add(1);
                }
            } else {
                sl.strikes = 0;
            }
        }
        if moved {
            cpu.discarded = cpu.discarded.saturating_add(1);
            continue;
        }
        let pln = cpu.pln;
        if let Some(slot) = out.status.get_mut(rank) {
            *slot = status.and_then(msr::therm_status).map(|mut st| {
                st.power_limit &= pln;
                st
            });
        }
        if let Some(slot) = out.vid.get_mut(rank) {
            *slot = vid.and_then(msr::core_voltage);
        }
    }
    Ok(out)
}

/// One cycle as one budgeted sequence: the slow MSRs when due, the package status and limit reasons, then each
/// core on its own logical processor. The thread's affinity is restored after the sequence on every path (a fatal
/// error included). Returns the samples of the groups this CPU has.
pub fn read_cycle<E: Exec>(
    s: &mut Session<'_, E>,
    pin: &mut dyn Pinning,
    cpu: &mut IntelCpu,
    now: &dyn Fn() -> Instant,
) -> Result<Vec<BoardSample>, CallError> {
    let start = now();
    let outcome = s.sequence(cpu.max_calls(), |s| {
        if cpu
            .last_slow
            .is_none_or(|t| start.saturating_duration_since(t) >= SLOW_PERIOD)
        {
            cpu.last_slow = Some(start);
            if let Some(v) = read(s, cpu, IntelMsr::TemperatureTarget, 0, start)? {
                cpu.target = msr::temperature_target(v);
            }
            if let Some(v) = read(s, cpu, IntelMsr::RaplPowerUnit, 0, start)? {
                cpu.unit = msr::power_unit(v);
            }
            if let Some(v) = read(s, cpu, IntelMsr::PkgPowerLimit, 0, start)? {
                cpu.limit = cpu.unit.and_then(|u| msr::pkg_power_limit(v, u));
            }
        }
        let pln = cpu.pln;
        let package = read(s, cpu, IntelMsr::PackageThermStatus, 0, start)?
            .and_then(msr::package_therm_status)
            .map(|mut p| {
                p.power_limit &= pln;
                p
            });
        let reasons =
            read(s, cpu, IntelMsr::PerfLimitReasons, 0, start)?.and_then(msr::limit_reasons);
        let cores = read_cores(s, pin, cpu, start, now)?;
        Ok(samples(cpu, package, reasons, &cores))
    });
    let restored = pin.restore();
    let samples = outcome?;
    restored.map_err(|e| CallError {
        code: 0,
        detail: format!("the thread affinity was not restored: {e}"),
        fatal: false,
    })?;
    Ok(samples)
}

/// The samples of one cycle.
fn samples(
    cpu: &IntelCpu,
    package: Option<msr::PackageThermStatus>,
    reasons: Option<msr::LimitReasons>,
    cores: &PerCore,
) -> Vec<BoardSample> {
    let statuses: Vec<msr::ThermStatus> = cores.status.iter().flatten().copied().collect();
    let throttled = package.is_some() || reasons.is_some() || !statuses.is_empty();
    // The mask is below 2^9: an exact f32 integer.
    #[allow(clippy::cast_precision_loss)]
    let mask = throttled.then(|| msr::throttle_mask(package, &statuses, reasons) as f32);
    let target = cpu.target;
    let mut out = vec![BoardSample::new(
        BoardGroup::IntelPackage,
        &[
            target.zip(package).map(|(t, p)| t.below(p.readout)),
            target.map(msr::TemperatureTarget::limit),
            mask,
            cpu.limit.and_then(|l| l.pl1_w),
            cpu.limit.and_then(|l| l.pl2_w),
            cpu.limit.map(|l| l.tau_s),
        ],
    )];
    if cpu.has(IntelMsr::ThermStatus) {
        let temps: Vec<Option<f32>> = cores
            .status
            .iter()
            .map(|s| s.zip(target).and_then(|(s, t)| msr::core_temperature(s, t)))
            .collect();
        out.push(BoardSample::new(BoardGroup::IntelCoreTemperature, &temps));
    }
    if cpu.has(IntelMsr::PerfStatus) {
        out.push(BoardSample::new(BoardGroup::IntelCoreVoltage, &cores.vid));
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
#[path = "intel_msr_tests.rs"]
mod tests;
