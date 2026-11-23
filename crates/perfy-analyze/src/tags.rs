//! Tag conditions (docs/design/analytics.md §6) and the state some of them keep across seconds
//! (`thermal_limit` ≥ 3 samples or the throttle bits of the last 5, the plateau rule of `probable_power_limit` and
//! its episode reference clock, `x3d_misplaced` ≥ 30 s, `encoder_bound` ≥ 5 s, `vm_at_cap` ≥ 60 s, `smr_cliff`
//! windows, `pagefile_grew` and `nvme_thermal` counter deltas).

use crate::inventory::{DiskClass, NetKind};
use crate::label::{CappedTest, Tag, Tags};
use crate::pipeline::SMOOTHING_WINDOW;
use crate::score::{
    COMPRESSION_GROWTH_BYTES_PER_S, GPU_POWER_CAP_RATIO, ONSET, PAGING_PAGES_PER_S,
    SATURATED_THREAD, ScoreContext, TopThread, VRAM_FULL, mem_pressure, queue_per_lp,
};
use crate::signals::{PackageSignals, SecondInput, clock_mhz, finite, ratio, temperature_limit_c};
use crate::workload::{Workload, cpu_share};
use perfy_model::board::intel_msr::throttle;
use std::collections::VecDeque;

/// SDK value / limit for `ppt_limit`, `tdc_limit`, `edc_limit`, and RAPL / the SDK's PPT limit for
/// `probable_power_limit` [P].
pub const POWER_LIMIT_RATIO: f64 = 0.97;
/// `thermal_limit` on AMD: Tctl ≥ the SDK's cHTC limit, else the model's TjMax of the CPU facts table, − 2 °C for ≥ 3
/// samples; without either limit no thermal tag comes from the temperature (CS-F02, cpu-support.md §6.2) [P].
pub const THERMAL_MARGIN_C: f64 = 2.0;
pub const THERMAL_SAMPLES: u32 = 3;
/// Throttle-bit tags (`thermal_limit` on Intel, cpu-support.md §6.2 and §6.3): the bit in ≥ 3 of the last 5
/// samples [P].
pub const THROTTLE_WINDOW: usize = 5;
pub const THROTTLE_HITS: usize = 3;
/// The episode reference clock: the median package actual frequency over the first 10 s of a CPU_ALL episode,
/// from at least 5 of them [P].
pub const EPISODE_REFERENCE_SECONDS: u32 = 10;
pub const EPISODE_REFERENCE_MIN_SAMPLES: usize = 5;
/// Plateau rule of `probable_power_limit` without a measured limit (CS-F01, cpu-support.md §6.3): for the last 20 s
/// of the episode after its first 10 s, package power within 3 % (coefficient of variation), the clock ≥ 8 % below
/// the reference, `u` ≥ .9 and, with a known package temperature and limit, the temperature below the limit − 5 °C
/// [P].
pub const PLATEAU_SECONDS: usize = 20;
pub const PLATEAU_POWER_CV: f64 = 0.03;
pub const PLATEAU_CLOCK_RATIO: f64 = 0.92;
pub const PLATEAU_MIN_BUSY: f64 = 0.9;
pub const PLATEAU_TEMP_MARGIN_C: f64 = 5.0;
/// `pl1_limit`, `pl2_limit` without the limit reasons (0x64F): a sample with the unnamed power-limit bit counts for
/// PL1 with package power within ± 3 % of PL1, for PL2 with package power ≥ .97 × PL2 (cpu-support.md §6.3) [P].
pub const PL1_BAND: f64 = 0.03;
/// `ecore_misplaced` (cpu-support.md §6.3): E-class busy ≥ .40 and ≥ 2 × P-class busy, P-class busy ≤ .30, ≥ 50 % of
/// the P-core logical processors unparked, the game foreground and ≥ 60 % of CPU time, for ≥ 30 s [P].
pub const ECORE_MIN_BUSY: f64 = 0.40;
pub const ECORE_RATIO: f64 = 2.0;
pub const ECORE_MAX_P_BUSY: f64 = 0.30;
pub const ECORE_MIN_P_UNPARKED: f64 = 0.5;
/// `ccd_split_game`: every CCD busy ≥ .25 and the least busy ≥ .5 × the busiest, the game ≥ 60 % of CPU time, for
/// ≥ 30 s, on an AMD part with ≥ 2 CCDs and no V-Cache CCD (information only) [P].
pub const SPLIT_MIN_BUSY: f64 = 0.25;
pub const SPLIT_BALANCE: f64 = 0.5;
/// `clock_deficit`: package actual frequency < 0.9 × the episode reference ([`EpisodeClock`], the median over the
/// first 10 s of the current CPU_ALL episode; COOLING-REF, DEC-152) [P].
pub const CLOCK_DEFICIT_RATIO: f64 = 0.9;
/// `parked_ccd`: parked CPUs < 5 % busy and `q ≥ 2` [P].
pub const PARKED_MAX_BUSY: f64 = 0.05;
pub const PARKED_MIN_QUEUE: f64 = 2.0;
/// `x3d_misplaced`: the CCD without V-Cache unparked and busy ≥ 2 × the V-Cache CCD, for ≥ 30 s, with the game
/// at ≥ 60 % of CPU time [P].
pub const X3D_CCD_RATIO: f64 = 2.0;
pub const X3D_SECONDS: u32 = 30;
pub const X3D_GAME_CPU_SHARE: f64 = 0.6;
/// `standby_depleted`: standby < 2 % of RAM [P].
pub const STANDBY_DEPLETED: f64 = 0.02;
/// `commit_high`: c ≥ .9 [PAL].
pub const COMMIT_HIGH: f64 = 0.9;
/// `vm_at_cap`: VM working set ≥ 95 % of its cap (default 50 % of RAM) for ≥ 60 s [P].
pub const VM_CAP_RATIO: f64 = 0.95;
pub const VM_CAP_SECONDS: u32 = 60;
/// GPU `thermal`: hotspot ≥ limit − 3 °C [P].
pub const GPU_THERMAL_MARGIN_C: f64 = 3.0;
/// Item 411 (G-05): `gpu_hot_gap`: the hotspot at its limit while at least this much above the edge temperature [P].
/// AMD gives no limit for the difference (its statement that a 110 °C junction temperature is within specification
/// covers the hotspot alone), so the tag describes: GPU cooling states its share and judges nothing from it.
pub const GPU_HOT_GAP_C: f64 = 30.0;
/// Item 411 (G-05): `gpu_fan_stopped`: a fan reading at or below this is a stopped fan: 0 rpm (ADLX reads 0 in its
/// zero-rpm mode), or, without an rpm reading, an intended speed of 0 % (NVML) [P].
pub const GPU_FAN_STOPPED_RPM: f64 = 0.5;
pub const GPU_FAN_STOPPED_DUTY: f64 = 0.005;
/// Item 411 (G-12): `pcie_slow`: PCIe link readings outside these are no reading: generations 1 to 8, widths 1 to 32
/// lanes (the range of the agent's metrics).
pub const PCIE_GENERATIONS: std::ops::RangeInclusive<f64> = 1.0..=8.0;
pub const PCIE_WIDTHS: std::ops::RangeInclusive<f64> = 1.0..=32.0;
/// `encoder_bound`: VideoCodec ≥ 0.90 for ≥ 5 s [P].
pub const ENCODER_BUSY: f64 = 0.90;
pub const ENCODER_SECONDS: u32 = 5;
/// `vram_bw`: `INFO_ACTIVITY_MEM` ≥ 0.8 while GPU is ON [P].
pub const VRAM_BW_ACTIVITY: f64 = 0.8;
/// `smr_cliff` [P]: write run ≥ 20 MB/s for ≥ 30 s; B0 = P90 over its first 60 s; W < .3 · B0, b ≥ .9 and
/// (write latency ≥ 100 ms or Q ≥ 4) on ≥ 20 of the last 30 samples.
pub const SMR_RUN_BYTES_PER_S: f64 = 20e6;
pub const SMR_RUN_SECONDS: u32 = 30;
pub const SMR_BASELINE_SECONDS: usize = 60;
pub const SMR_DROP_RATIO: f64 = 0.3;
pub const SMR_BUSY: f64 = 0.9;
pub const SMR_WRITE_LATENCY_MS: f64 = 100.0;
pub const SMR_QUEUE: f64 = 4.0;
pub const SMR_WINDOW: usize = 30;
pub const SMR_HITS: usize = 20;
/// `smr_cliff` (249, AR-08): once the run has started, a busy second that still writes (at least this rate) keeps it,
/// since a cliff can fall below [`SMR_RUN_BYTES_PER_S`] [P].
pub const SMR_KEEP_BYTES_PER_S: f64 = 1e6;
/// `smr_cliff` (249): a hit needs reads below this rate in the same second: concurrent reads slow a hard disk's writes
/// without any cache filling [P].
pub const SMR_READ_MAX_BYTES_PER_S: f64 = 5e6;
/// `stutter_disk`: HDD read latency ≥ 50 ms during stutter. Per-process disk latency needs ETW, so the disk's
/// read latency is used [P].
pub const STUTTER_DISK_LATENCY_MS: f64 = 50.0;
/// `nvme_thermal`: composite ≥ WCTEMP − 3 °C [P].
pub const NVME_THERMAL_MARGIN_C: f64 = 3.0;
/// `retrans`: retransmitted / sent ≥ 2 % [P].
pub const RETRANS_RATIO: f64 = 0.02;
/// `wifi_degraded`: RSSI < −67 dBm or PHY < 50 % of its 7-day median during a NET episode [P].
pub const WIFI_RSSI_DBM: f64 = -67.0;
pub const WIFI_PHY_RATIO: f64 = 0.5;
/// `wan_bound`: throughput within 10 % of the WAN rate while NET is ON [P].
pub const WAN_BOUND_RATIO: f64 = 0.9;
/// `air_link`: Wi-Fi tx ≥ 50 Mbit/s during VR [P].
pub const AIR_LINK_BPS: f64 = 50e6;

/// Everything the tag conditions read for one second.
pub struct TagInputs<'a> {
    pub input: &'a SecondInput,
    pub ctx: &'a ScoreContext<'a>,
    pub top: Option<&'a TopThread>,
    /// S̃ of CPU_ALL (gates the CPU_ALL limit tags).
    pub cpu_all_smoothed: Option<f64>,
    pub capped: &'a CappedTest,
    /// Per scored adapter: (adapter, v, spill).
    pub vram: &'a [(usize, Option<f64>, bool)],
    /// Adapters whose GPU resource is ON.
    pub gpu_on: &'a [usize],
    /// Interfaces whose NET resource is ON.
    pub net_on: &'a [usize],
}

#[derive(Debug, Clone, Default)]
struct SmrState {
    run_secs: u32,
    first_writes: Vec<f64>,
    window: VecDeque<bool>,
}

/// The reference clock of the current CPU_ALL episode (S̃ ≥ .6): the median package actual frequency over the
/// episode's first [`EPISODE_REFERENCE_SECONDS`] seconds, from at least [`EPISODE_REFERENCE_MIN_SAMPLES`] finite
/// positive readings. It restarts when the episode ends and on a gap, so the online classifier and the offline
/// recompute give it the same value. The plateau rule and `clock_deficit` read it (COOLING-REF, DEC-152). It is
/// stored with the labels (`label.clock.reference`, N3C-F01), so that Explain, the collector's cross scan and its
/// cool-start read take a run's reference from them instead of rebuilding it from a part of the run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EpisodeClock {
    seconds: u32,
    first: Vec<f64>,
}

impl EpisodeClock {
    /// One ACTIVE second: inside an episode or not, with the package actual frequency (MHz) when known.
    pub fn observe(&mut self, in_episode: bool, freq_mhz: Option<f64>) {
        if !in_episode {
            *self = EpisodeClock::default();
            return;
        }
        self.seconds = self.seconds.saturating_add(1);
        if self.seconds <= EPISODE_REFERENCE_SECONDS
            && let Some(f) = clock_mhz(freq_mhz)
        {
            self.first.push(f);
        }
    }

    /// Seconds of the current episode so far (0 outside one).
    pub fn seconds(&self) -> u32 {
        self.seconds
    }

    /// The reference, MHz: available once the episode's first seconds are over, when enough of them had a
    /// reading.
    pub fn reference_mhz(&self) -> Option<f64> {
        if self.seconds <= EPISODE_REFERENCE_SECONDS
            || self.first.len() < EPISODE_REFERENCE_MIN_SAMPLES
        {
            return None;
        }
        let mut v = self.first.clone();
        v.sort_by(f64::total_cmp);
        let n = v.len();
        let mid = n / 2;
        if n % 2 == 1 {
            v.get(mid).copied()
        } else {
            Some((v.get(mid - 1)? + v.get(mid)?) / 2.0)
        }
    }
}

/// One passing second of the plateau rule: its package power, and whether its package temperature was read against
/// a limit (else the rule passed it without one, N3C-F09).
#[derive(Debug, Clone, Copy, PartialEq)]
struct PlateauSecond {
    power_w: f64,
    temperature_read: bool,
}

/// The seconds of the plateau rule: per second after the episode's first seconds, the second when it met the clock,
/// busy and temperature conditions, else `None`.
#[derive(Debug, Clone, Default)]
struct PlateauState {
    window: VecDeque<Option<PlateauSecond>>,
}

/// A plateau of [`PLATEAU_SECONDS`]: the power's coefficient of variation, and whether every second had a package
/// temperature below its limit (without, a temperature limit cannot be told from a power limit, N3C-F09).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Plateau {
    cv: f64,
    temperature_read: bool,
}

impl PlateauState {
    /// Adds a second (`None`: outside the rule's span, the window restarts); returns the plateau when the window holds
    /// [`PLATEAU_SECONDS`] passing seconds and the power's coefficient of variation is within [`PLATEAU_POWER_CV`].
    fn observe(&mut self, second: Option<Option<PlateauSecond>>) -> Option<Plateau> {
        let Some(passing) = second else {
            self.window.clear();
            return None;
        };
        self.window.push_back(passing);
        while self.window.len() > PLATEAU_SECONDS {
            self.window.pop_front();
        }
        if self.window.len() < PLATEAU_SECONDS {
            return None;
        }
        let seconds: Vec<PlateauSecond> = self
            .window
            .iter()
            .copied()
            .collect::<Option<Vec<PlateauSecond>>>()?;
        let n = seconds.len() as f64;
        let mean = seconds.iter().map(|s| s.power_w).sum::<f64>() / n;
        if mean <= 0.0 {
            return None;
        }
        let var = seconds
            .iter()
            .map(|s| (s.power_w - mean).powi(2))
            .sum::<f64>()
            / n;
        let cv = var.sqrt() / mean;
        (cv <= PLATEAU_POWER_CV).then_some(Plateau {
            cv,
            temperature_read: seconds.iter().all(|s| s.temperature_read),
        })
    }
}

/// The package temperature and its limit, °C: Intel `cpu.temp.package` and `cpu.temp.limit` (broker); AMD Tctl
/// with the SDK's cHTC limit, else the model's TjMax of the CPU facts table (CS-F02). A limit outside the plausible
/// range is ignored and the next source taken (N3C-F04).
fn package_temperature(
    input: &SecondInput,
    inv: &crate::inventory::Inventory,
) -> (Option<f64>, Option<f64>) {
    let msr = input.cpu.msr;
    let sdk = input.cpu.sdk;
    let intel = msr.and_then(|m| finite(m.package_temp_c));
    match intel {
        Some(t) => (
            Some(t),
            msr.and_then(|m| temperature_limit_c(m.temp_limit_c))
                .or(temperature_limit_c(inv.cpu.tjmax_c)),
        ),
        None => (sdk.and_then(|s| finite(s.tctl_c)), amd_limit(input, inv)),
    }
}

/// AMD's temperature limit, °C: the SDK's cHTC limit, else the model's TjMax of the CPU facts table, each only in
/// the plausible range (N3C-F04: a 0 °C cHTC made every all-core second a thermal limit).
fn amd_limit(input: &SecondInput, inv: &crate::inventory::Inventory) -> Option<f64> {
    input
        .cpu
        .sdk
        .and_then(|s| temperature_limit_c(s.chtc_limit_c))
        .or(temperature_limit_c(inv.cpu.tjmax_c))
}

/// #193: a power limit as the tag rules take it: finite and above 0.
fn power_limit(x: Option<f64>) -> Option<f64> {
    finite(x).filter(|l| *l > 0.0)
}

/// #193: Tctl of each package of a machine with several processors against its own limit, as [`amd_limit`] takes
/// it (the package's cHTC limit in the plausible range, else the model's TjMax): the package with the least headroom;
/// without a limit on any package, the highest Tctl.
fn nearest_tctl(
    packages: &[PackageSignals],
    inv: &crate::inventory::Inventory,
) -> (Option<f64>, Option<f64>) {
    let tjmax = temperature_limit_c(inv.cpu.tjmax_c);
    let mut best: Option<(f64, f64)> = None;
    for p in packages {
        let (Some(t), Some(l)) = (
            finite(p.tctl_c),
            temperature_limit_c(p.chtc_limit_c).or(tjmax),
        ) else {
            continue;
        };
        if best.is_none_or(|(bt, bl)| t - l > bt - bl) {
            best = Some((t, l));
        }
    }
    match best {
        Some((t, l)) => (Some(t), Some(l)),
        None => (
            packages
                .iter()
                .filter_map(|p| finite(p.tctl_c))
                .reduce(f64::max),
            None,
        ),
    }
}

/// #193: the package power and PPT limit of the package nearest its limit (the highest share), from the packages
/// with a PPT limit ([`power_limit`]); `None` when no package has one.
fn nearest_ppt_cap(packages: &[PackageSignals]) -> Option<(Option<f64>, f64)> {
    let share = |(w, cap): &(Option<f64>, f64)| w.map_or(f64::NEG_INFINITY, |w| w / cap);
    let mut best: Option<(Option<f64>, f64)> = None;
    for p in packages {
        let Some(cap) = power_limit(p.ppt_limit_w) else {
            continue;
        };
        let pair = (finite(p.power_w), cap);
        if best.is_none_or(|b| share(&pair) > share(&b)) {
            best = Some(pair);
        }
    }
    best
}

/// One sample of the throttle window: the bits the processor reported, and the PL1 or PL2 bit inferred from package
/// power for a power limit it reported without naming it (cpu-support.md §6.3). Kept apart so that Explain words an
/// inferred hit as inferred (N3C-F07).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ThrottleSample {
    reported: u32,
    inferred: u32,
}

/// Seconds since a source last gave a value: a source counts as present for [`THROTTLE_WINDOW`] seconds after its
/// last value, so one missing sample does not hand its rule to the inference (N3C-F06).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Recent(Option<u32>);

impl Recent {
    /// One second, with a value or not; returns whether the source counts as present.
    fn observe(&mut self, value: bool) -> bool {
        self.0 = if value {
            Some(0)
        } else {
            self.0.map(|a| a.saturating_add(1))
        };
        self.0
            .is_some_and(|a| usize::try_from(a).is_ok_and(|a| a < THROTTLE_WINDOW))
    }
}

/// Cross-second state of the tag conditions.
#[derive(Debug, Clone, Default)]
pub struct TagState {
    thermal_run: u32,
    /// The `cpu.throttle` bits of the last [`THROTTLE_WINDOW`] ACTIVE seconds (`None` without a reading).
    throttle: VecDeque<Option<ThrottleSample>>,
    /// The SDK's PPT value and the broker's Intel limits (N3C-F06).
    sdk_ppt: Recent,
    msr_limits: Recent,
    /// The reference clock of the current CPU_ALL episode.
    clock: EpisodeClock,
    /// How many seconds this state has evaluated since it was created (ACTIVE or IDLE); a reset (gap, IDLE) keeps
    /// it (N3C-F01, N3K-F01).
    evaluated: usize,
    /// A gap or an IDLE second came after the first evaluated second: a run that starts later is seen from its
    /// start (N3K-F01).
    lead_lost: bool,
    /// The current CPU_ALL run is taken as under way at the first seconds this state evaluated: in a recompute its
    /// first seconds may lie before the recomputed range, so the reference stored with the labels is taken
    /// (N3C-F01). It counts as such when it begins within the first [`SMOOTHING_WINDOW`] seconds, as the
    /// recompute's smoothed score is not warm before then and may hold the gate shut over seconds that were in the
    /// run (N3K-F01).
    opening: bool,
    /// The reference clock of the last evaluated second, MHz, and whether it came from the stored labels.
    reference: Option<(f64, bool)>,
    plateau: PlateauState,
    x3d_run: u32,
    ecore_run: u32,
    split_run: u32,
    encoder_run: u32,
    vm_cap_run: u32,
    prev_commit_limit: Option<u64>,
    prev_nvme_events: Vec<Option<u64>>,
    smr: Vec<SmrState>,
}

fn p90(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut v = values.to_vec();
    v.sort_by(f64::total_cmp);
    let idx = ((v.len() as f64 - 1.0) * 0.9).round() as usize;
    v.get(idx.min(v.len() - 1)).copied()
}

impl TagState {
    pub fn new() -> TagState {
        TagState::default()
    }

    /// A gap in the input: run counters and windows restart. The next CPU_ALL run begins after the gap, inside the
    /// input, so whether a second was seen is kept.
    pub fn reset(&mut self) {
        let evaluated = self.evaluated;
        *self = TagState::default();
        self.evaluated = evaluated;
        self.lead_lost = evaluated > 0;
    }

    /// The reference clock of the current CPU_ALL episode (Explain, `clock_deficit`).
    pub fn episode_clock(&self) -> &EpisodeClock {
        &self.clock
    }

    /// The reference clock the tag rules used in the last evaluated second, MHz (`label.clock.reference`): the
    /// episode clock's, or in a recompute the stored one of a run under way when the range began (N3C-F01).
    pub fn reference_mhz(&self) -> Option<f64> {
        self.reference.map(|(r, _)| r)
    }

    /// The seconds of the last [`THROTTLE_WINDOW`] whose reported throttle bits hold `bit` and pass `also`.
    fn throttle_hits(&self, bit: u32, also: impl Fn(u32) -> bool) -> usize {
        self.throttle
            .iter()
            .flatten()
            .filter(|s| s.reported & bit != 0 && also(s.reported))
            .count()
    }

    /// The seconds of the last [`THROTTLE_WINDOW`] that reported the PL1 or PL2 `bit`, and those whose unnamed power
    /// limit it was inferred for (N3C-F07).
    fn limit_hits(&self, bit: u32) -> (usize, usize) {
        let reported = self.throttle_hits(bit, |_| true);
        let inferred = self
            .throttle
            .iter()
            .flatten()
            .filter(|s| s.reported & bit == 0 && s.inferred & bit != 0)
            .count();
        (reported, inferred)
    }

    /// Tags of an IDLE second: only `bg_spinner` is evaluated (F15); run counters restart.
    pub fn evaluate_idle(&mut self, input: &SecondInput, top: Option<&TopThread>) -> Tags {
        let commit_limit = input.mem.commit_limit_bytes;
        self.reset();
        self.evaluated = self.evaluated.saturating_add(1);
        self.lead_lost = true;
        self.prev_commit_limit = commit_limit;
        let mut tags = Tags::EMPTY;
        tags.set(Tag::BgSpinner, bg_spinner(top));
        tags
    }

    /// Tags of an ACTIVE second, with one Explain line per tag that holds.
    pub fn evaluate(&mut self, ti: &TagInputs) -> (Tags, Vec<String>) {
        let mut tags = Tags::EMPTY;
        let mut why = Vec::new();
        let input = ti.input;
        let inv = ti.ctx.inv;
        let mut put = |tags: &mut Tags, tag: Tag, on: bool, detail: String| {
            if on {
                tags.insert(tag);
                why.push(format!("{}: {detail}", tag.name()));
            }
        };

        // CPU_ALL limit tags, gated on S̃ ≥ .6.
        let cpu_gate = ti.cpu_all_smoothed.is_some_and(|s| s >= ONSET);
        let sdk = input.cpu.sdk;
        let frac = |v: Option<f64>, l: Option<f64>| match (finite(v), finite(l)) {
            (Some(v), Some(l)) if l > 0.0 => Some(v / l),
            _ => None,
        };
        // #193: with several processors each package against its own PPT limit; the nearest counts.
        let packages = input.cpu.packages.as_slice();
        let several = packages.len() > 1;
        let ppt = if several {
            packages
                .iter()
                .filter_map(|p| frac(p.ppt_w, p.ppt_limit_w))
                .reduce(f64::max)
        } else {
            sdk.and_then(|s| frac(s.ppt_w, s.ppt_limit_w))
        };
        let tdc = sdk.and_then(|s| frac(s.tdc_a, s.tdc_limit_a));
        let edc = sdk.and_then(|s| frac(s.edc_a, s.edc_limit_a));
        for (tag, r) in [
            (Tag::PptLimit, ppt),
            (Tag::TdcLimit, tdc),
            (Tag::EdcLimit, edc),
        ] {
            put(
                &mut tags,
                tag,
                cpu_gate && r.is_some_and(|r| r >= POWER_LIMIT_RATIO),
                format!(
                    "value / limit {:.3} >= {POWER_LIMIT_RATIO} [P]",
                    r.unwrap_or(0.0)
                ),
            );
        }
        // Cross-second CPU state: the throttle bits of the last seconds, the episode's reference clock and the
        // plateau window (cpu-support.md §6.3).
        let (pl1_w, pl2_w) = input.cpu.msr.map_or((None, None), |m| {
            (
                finite(m.pl1_w).filter(|l| *l > 0.0),
                finite(m.pl2_w).filter(|l| *l > 0.0),
            )
        });
        let sample = if several {
            // #193: each package's bits, and a limit inferred from its own power and its own PL1 and PL2.
            packages
                .iter()
                .filter_map(|p| {
                    let reported = p.throttle?;
                    Some(ThrottleSample {
                        reported,
                        inferred: infer_power_limit(
                            reported,
                            finite(p.power_w),
                            power_limit(p.pl1_w),
                            power_limit(p.pl2_w),
                        ),
                    })
                })
                .reduce(|a, b| ThrottleSample {
                    reported: a.reported | b.reported,
                    inferred: a.inferred | b.inferred,
                })
        } else {
            input.cpu.msr.and_then(|m| {
                let reported = m.throttle?;
                Some(ThrottleSample {
                    reported,
                    inferred: infer_power_limit(
                        reported,
                        finite(input.cpu.package_power_w),
                        pl1_w,
                        pl2_w,
                    ),
                })
            })
        };
        self.throttle.push_back(sample);
        while self.throttle.len() > THROTTLE_WINDOW {
            self.throttle.pop_front();
        }
        // N3C-F06: whether the SDK's PPT value and the broker's Intel limits are read, from the last seconds, not
        // from this one alone: one missing sample does not hand the second to the plateau rule.
        let sdk_ppt = self.sdk_ppt.observe(if several {
            packages.iter().any(|p| finite(p.ppt_w).is_some())
        } else {
            sdk.and_then(|s| finite(s.ppt_w)).is_some()
        });
        let msr_limits = self.msr_limits.observe(if several {
            packages
                .iter()
                .any(|p| p.throttle.is_some() || p.pl1_w.is_some() || p.pl2_w.is_some())
        } else {
            input
                .cpu
                .msr
                .is_some_and(|m| m.throttle.is_some() || m.pl1_w.is_some() || m.pl2_w.is_some())
        });
        // N3C-F05: a 0 MHz, negative or absurd clock is no reading, as for the episode clock.
        let freq = clock_mhz(input.cpu.freq_mhz);
        let under_way = !self.lead_lost && self.evaluated < SMOOTHING_WINDOW;
        self.evaluated = self.evaluated.saturating_add(1);
        self.clock.observe(cpu_gate, freq);
        match self.clock.seconds() {
            0 => self.opening = false,
            1 => self.opening = under_way,
            _ => {}
        }
        // N3C-F01: a run already under way when a recompute starts has its first seconds before the range; its
        // reference is the one stored with the labels, else the episode clock's. N3K-F01: a label stored without a
        // reference (the online classifier had none) gives none; it is not rebuilt from the replay's part of the run.
        self.reference = match input.cpu.stored_reference_mhz.filter(|_| self.opening) {
            Some(stored) => clock_mhz(stored).map(|r| (r, true)),
            None => self.clock.reference_mhz().map(|r| (r, false)),
        };
        let reference = self.reference.map(|(r, _)| r);
        let from_labels = if self.reference.is_some_and(|(_, stored)| stored) {
            ", stored with the labels (the run was under way when the recomputed range began)"
        } else {
            ""
        };
        let pkg = finite(input.cpu.package_power_w);
        let (temp, temp_limit) = package_temperature(input, inv);
        let plateau_second = reference.map(|r| {
            let clock_low = freq.is_some_and(|f| f <= PLATEAU_CLOCK_RATIO * r);
            let busy = ratio(input.cpu.busy).is_some_and(|u| u >= PLATEAU_MIN_BUSY);
            // N3C-F09 (option (a), 2026-10-15): without a temperature against its limit the second passes, and the
            // Explain line says the limit may be the temperature.
            let (cool, temperature_read) = match (temp, temp_limit) {
                (Some(t), Some(l)) => (t < l - PLATEAU_TEMP_MARGIN_C, true),
                _ => (true, false),
            };
            pkg.filter(|_| clock_low && busy && cool)
                .map(|power_w| PlateauSecond {
                    power_w,
                    temperature_read,
                })
        });
        let plateau = self.plateau.observe(plateau_second);
        if !sdk_ppt {
            // A measured limit first (the SDK's PPT limit with the RAPL package power); Intel's broker limits have
            // their own tags; else the plateau rule (inferred). No constant prior (CS-F01).
            // #193: with several processors, each package's power against its own PPT limit.
            let measured = if several {
                nearest_ppt_cap(packages)
            } else {
                sdk.and_then(|s| finite(s.ppt_limit_w))
                    .filter(|c| *c > 0.0)
                    .map(|cap| (pkg, cap))
            };
            let (on, detail) = match measured {
                Some((power, cap)) => (
                    power.is_some_and(|p| p >= POWER_LIMIT_RATIO * cap),
                    format!(
                        "package power {:.1} W >= {POWER_LIMIT_RATIO} x PPT limit {cap:.0} W [P]",
                        power.unwrap_or(0.0)
                    ),
                ),
                None if msr_limits => (false, String::new()),
                None => (
                    plateau.is_some(),
                    format!(
                        "package power steady at {:.1} W (variation {:.1} % <= {:.0} %) for {PLATEAU_SECONDS} s with \
                         the clock {:.0} MHz <= {PLATEAU_CLOCK_RATIO} x {:.0} MHz of the episode's first \
                         {EPISODE_REFERENCE_SECONDS} s{from_labels}{} (inferred) [P]",
                        pkg.unwrap_or(0.0),
                        plateau.map_or(0.0, |p| p.cv) * 100.0,
                        PLATEAU_POWER_CV * 100.0,
                        freq.unwrap_or(0.0),
                        reference.unwrap_or(0.0),
                        if plateau.is_some_and(|p| !p.temperature_read) {
                            "; without a package temperature against its limit, a power or a temperature limit"
                        } else {
                            ""
                        }
                    ),
                ),
            };
            put(&mut tags, Tag::ProbablePowerLimit, cpu_gate && on, detail);
        }
        // #193: with several processors, the package with the least headroom to its own limit.
        let (tctl, amd_limit) = if several {
            nearest_tctl(packages, inv)
        } else {
            (sdk.and_then(|s| finite(s.tctl_c)), amd_limit(input, inv))
        };
        self.thermal_run = match (tctl, amd_limit) {
            (Some(t), Some(l)) if t >= l - THERMAL_MARGIN_C => self.thermal_run.saturating_add(1),
            _ => 0,
        };
        let thermal_bits = self.throttle_hits(throttle::THERMAL, |_| true);
        let (thermal, detail) = if thermal_bits >= THROTTLE_HITS {
            (
                true,
                format!(
                    "the processor reported thermal throttling in {thermal_bits} of the last {THROTTLE_WINDOW} \
                     samples [P]"
                ),
            )
        } else {
            (
                self.thermal_run >= THERMAL_SAMPLES,
                format!(
                    "Tctl {:.1} °C >= {:.0} - {THERMAL_MARGIN_C} °C for {} samples [P]",
                    tctl.unwrap_or(0.0),
                    amd_limit.unwrap_or(0.0),
                    self.thermal_run
                ),
            )
        };
        put(&mut tags, Tag::ThermalLimit, cpu_gate && thermal, detail);
        // COOLING-REF (DEC-152): against the clock of this all-core run's first seconds. A run that starts hot has
        // a lower reference, so its deficit is understated (the advice adds a learned cool-start clock).
        put(
            &mut tags,
            Tag::ClockDeficit,
            cpu_gate
                && matches!((freq, reference), (Some(f), Some(r)) if f < CLOCK_DEFICIT_RATIO * r),
            format!(
                "{:.0} MHz < {CLOCK_DEFICIT_RATIO} x {:.0} MHz, the median of this all-core run's first \
                 {EPISODE_REFERENCE_SECONDS} s{from_labels} [P]",
                freq.unwrap_or(0.0),
                reference.unwrap_or(0.0)
            ),
        );
        let q = queue_per_lp(input, inv);
        let parked = input
            .cpu
            .unparked
            .is_some_and(|u| u < inv.logical_processors)
            && ratio(input.cpu.parked_max_busy).is_some_and(|b| b < PARKED_MAX_BUSY)
            && q.is_some_and(|q| q >= PARKED_MIN_QUEUE);
        put(
            &mut tags,
            Tag::ParkedCcd,
            cpu_gate && parked,
            format!(
                "{} of {} CPUs unparked, q {:.2} >= {PARKED_MIN_QUEUE} [P]",
                input.cpu.unparked.unwrap_or(0),
                inv.logical_processors,
                q.unwrap_or(0.0)
            ),
        );

        // Intel's measured limits from the broker's throttle bits (cpu-support.md §6.3): a bit in ≥ 3 of the last 5
        // samples; a PL1 or PL2 hit inferred from package power for an unnamed power limit is worded as inferred
        // (N3C-F07). `prochot` is not gated on CPU_ALL: the board slows the processor whatever its load.
        let window = THROTTLE_WINDOW;
        let equal = same_power_limit(pl1_w, pl2_w);
        for (tag, bit, what, at) in [
            (
                Tag::Pl1Limit,
                throttle::PL1,
                "PL1 limiting",
                if equal {
                    "within 3 % of PL1 (PL1 and PL2 are the same limit)"
                } else {
                    "within 3 % of PL1"
                },
            ),
            (
                Tag::Pl2Limit,
                throttle::PL2,
                "PL2 limiting",
                ">= 0.97 x PL2",
            ),
            (
                Tag::CurrentLimit,
                throttle::CURRENT,
                "a current or electrical limit",
                "",
            ),
        ] {
            let (reported, inferred) = self.limit_hits(bit);
            let n = reported + inferred;
            let detail = match (reported, inferred) {
                (_, 0) => {
                    format!("the processor reported {what} in {n} of the last {window} samples [P]")
                }
                (0, i) => format!(
                    "the processor reported a power limit without naming it, with package power {at}, in {i} of the \
                     last {window} samples (inferred) [P]"
                ),
                (r, i) => format!(
                    "the processor reported {what} in {r} and a power limit without naming it, with package power \
                     {at}, in {i} of the last {window} samples (inferred) [P]"
                ),
            };
            put(&mut tags, tag, cpu_gate && n >= THROTTLE_HITS, detail);
        }
        let prochot = self.throttle_hits(throttle::PROCHOT, |b| b & throttle::THERMAL == 0);
        put(
            &mut tags,
            Tag::Prochot,
            prochot >= THROTTLE_HITS,
            format!(
                "PROCHOT asserted from outside the processor (board or voltage regulator) without its own thermal \
                 throttling in {prochot} of the last {window} samples [P]"
            ),
        );

        // Thread tags.
        put(
            &mut tags,
            Tag::ThreadPool,
            ti.top.is_some_and(|t| t.k > 2),
            format!(
                "top process has k = {} > 2 saturated threads [P]",
                ti.top.map_or(0, |t| t.k)
            ),
        );
        put(
            &mut tags,
            Tag::BgSpinner,
            bg_spinner(ti.top),
            "saturated thread with w = 0.5 [P]".into(),
        );
        let game = ti
            .ctx
            .workload
            .filter(|w| w.workload == Workload::Game && ti.ctx.frames.is_some());
        let game_share = game.map(|w| {
            input
                .processes
                .as_deref()
                .map_or(0.0, |p| cpu_share(p, |q| w.members.contains(&q.key)))
        });
        let x3d_now =
            game_share.is_some_and(|s| s >= X3D_GAME_CPU_SHARE) && ccd_misplaced(input, inv);
        self.x3d_run = if x3d_now {
            self.x3d_run.saturating_add(1)
        } else {
            0
        };
        put(
            &mut tags,
            Tag::X3dMisplaced,
            self.x3d_run >= X3D_SECONDS,
            format!(
                "game presents with the CCD without V-Cache unparked and >= 2 x the V-Cache CCD, for {} s \
                 (inferred) [P]",
                self.x3d_run
            ),
        );

        // A game on the E-cores of a hybrid part, in the foreground (not behind Perfy's own window, GAME-FOCUS).
        let foreground = game.is_some_and(|w| {
            input
                .session
                .foreground
                .is_some_and(|f| w.members.contains(&f))
        });
        // N3C-F08: an Intel hybrid part only, never one with a V-Cache CCD (`x3d_misplaced` has those): an AMD part
        // with two efficiency classes (Zen 5c) has no E-cores to name, and the exclusion with `x3d_misplaced` must
        // not rest on X3D parts reporting one class.
        let intel_hybrid = inv.cpu.vendor == Some(crate::advice::cpus::CpuVendor::Intel)
            && !inv.ccds.iter().any(|c| c.vcache);
        let hybrid = hybrid_busy(input, inv).filter(|_| intel_hybrid);
        let ecore_now = foreground
            && game_share.is_some_and(|s| s >= X3D_GAME_CPU_SHARE)
            && hybrid.is_some_and(|h| {
                h.e_busy >= ECORE_MIN_BUSY
                    && h.e_busy >= ECORE_RATIO * h.p_busy
                    && h.p_busy <= ECORE_MAX_P_BUSY
                    && h.p_unparked >= ECORE_MIN_P_UNPARKED
            });
        self.ecore_run = if ecore_now {
            self.ecore_run.saturating_add(1)
        } else {
            0
        };
        let h = hybrid.unwrap_or_default();
        put(
            &mut tags,
            Tag::EcoreMisplaced,
            self.ecore_run >= X3D_SECONDS,
            format!(
                "the game in the foreground with E-cores busy {:.2} >= {ECORE_RATIO} x P-cores {:.2}, P-cores \
                 {:.0} % unparked, for {} s (inferred) [P]",
                h.e_busy,
                h.p_busy,
                h.p_unparked * 100.0,
                self.ecore_run
            ),
        );
        // A game spread over both CCDs of a part without V-Cache (information only).
        let split = ccd_split(input, inv);
        let split_now = game_share.is_some_and(|s| s >= X3D_GAME_CPU_SHARE) && split.is_some();
        self.split_run = if split_now {
            self.split_run.saturating_add(1)
        } else {
            0
        };
        put(
            &mut tags,
            Tag::CcdSplitGame,
            self.split_run >= X3D_SECONDS,
            format!(
                "the game presents with every CCD busy ({}) >= {SPLIT_MIN_BUSY} and the least busy >= \
                 {SPLIT_BALANCE} x the busiest, for {} s (inferred) [P]",
                split
                    .unwrap_or_default()
                    .iter()
                    .enumerate()
                    .map(|(c, b)| format!("CCD {c} {b:.2}"))
                    .collect::<Vec<_>>()
                    .join(", "),
                self.split_run
            ),
        );

        // Memory and commit. Hard faults count as paging only under physical memory pressure (§5.2: while P = 0
        // they are file I/O, such as a game reading its assets through mapped files; BC-312).
        let h = finite(input.mem.pages_input_per_s);
        let p = mem_pressure(input);
        put(
            &mut tags,
            Tag::Paging,
            h.is_some_and(|h| h >= PAGING_PAGES_PER_S) && p.is_some_and(|p| p > 0.0),
            format!(
                "h {:.0} pages/s >= {PAGING_PAGES_PER_S} with P {:.2} > 0 (available < 10 %) [P]",
                h.unwrap_or(0.0),
                p.unwrap_or(0.0)
            ),
        );
        let growth = finite(input.mem.compression_growth_bytes_per_s);
        put(
            &mut tags,
            Tag::CompressionGrowth,
            growth.is_some_and(|g| g >= COMPRESSION_GROWTH_BYTES_PER_S),
            format!(
                "compression grows {:.0} MB/s >= 50 MB/s [P]",
                growth.unwrap_or(0.0) / 1e6
            ),
        );
        let standby = ratio(input.mem.standby);
        put(
            &mut tags,
            Tag::StandbyDepleted,
            standby.is_some_and(|s| s < STANDBY_DEPLETED),
            format!(
                "standby {:.3} < {STANDBY_DEPLETED} of RAM [P]",
                standby.unwrap_or(0.0)
            ),
        );
        let c = ratio(input.mem.commit);
        put(
            &mut tags,
            Tag::CommitHigh,
            c.is_some_and(|c| c >= COMMIT_HIGH),
            format!("c {:.3} >= {COMMIT_HIGH} [PAL]", c.unwrap_or(0.0)),
        );
        let limit_now = input.mem.commit_limit_bytes;
        put(
            &mut tags,
            Tag::PagefileGrew,
            matches!((self.prev_commit_limit, limit_now), (Some(a), Some(b)) if b > a),
            "the commit limit increased".into(),
        );
        if limit_now.is_some() {
            self.prev_commit_limit = limit_now;
        }
        let vm_cap = input.mem.vm_cap_bytes.unwrap_or(inv.ram_bytes / 2).max(1);
        let vm_at_cap = input
            .mem
            .vm_working_set_bytes
            .is_some_and(|ws| ws as f64 >= VM_CAP_RATIO * vm_cap as f64);
        self.vm_cap_run = if vm_at_cap {
            self.vm_cap_run.saturating_add(1)
        } else {
            0
        };
        put(
            &mut tags,
            Tag::VmAtCap,
            self.vm_cap_run >= VM_CAP_SECONDS,
            format!(
                "VM working set >= {VM_CAP_RATIO} x cap for {} s [P]",
                self.vm_cap_run
            ),
        );

        // GPU and VRAM.
        let mut encoder_now = false;
        for g in &input.gpus {
            if !crate::score::scored_gpu(inv, g.adapter) {
                continue;
            }
            let cap = crate::score::gpu_power_cap_w(inv, g);
            let power = finite(g.board_power_w);
            put(
                &mut tags,
                Tag::Power,
                matches!((power, cap), (Some(p), Some(c)) if p >= GPU_POWER_CAP_RATIO * c)
                    || g.power_throttle == Some(true),
                format!(
                    "board power {:.0} W >= {GPU_POWER_CAP_RATIO} x {:.0} W, or throttle status [P]",
                    power.unwrap_or(0.0),
                    cap.unwrap_or(0.0)
                ),
            );
            let hot = matches!((finite(g.hotspot_c), crate::score::gpu_hotspot_limit_c(inv, g)),
                (Some(t), Some(l)) if t >= l - GPU_THERMAL_MARGIN_C);
            let at_limit = hot || g.thermal_throttle == Some(true);
            put(
                &mut tags,
                Tag::Thermal,
                at_limit,
                format!("hotspot >= limit - {GPU_THERMAL_MARGIN_C} °C, or throttle status [P]"),
            );
            // Item 411 (G-05): the card's cooling.
            put(
                &mut tags,
                Tag::GpuHwThermal,
                g.hw_thermal_slowdown == Some(true),
                "the driver reported HW Thermal Slowdown (clocks cut by half or more for heat)"
                    .into(),
            );
            let (stopped, fan) = match (finite(g.fan_rpm), finite(g.fan_duty)) {
                (Some(rpm), _) => (rpm <= GPU_FAN_STOPPED_RPM, format!("fan {rpm:.0} rpm")),
                (None, Some(duty)) => (
                    duty <= GPU_FAN_STOPPED_DUTY,
                    format!("fan duty {:.0} %", duty * 100.0),
                ),
                (None, None) => (false, "no fan reading".to_owned()),
            };
            put(
                &mut tags,
                Tag::GpuFanStopped,
                at_limit && stopped,
                format!("{fan} while the card was at its temperature limit [P]"),
            );
            let gap = match (finite(g.hotspot_c), finite(g.edge_c)) {
                (Some(h), Some(e)) => Some(h - e),
                _ => None,
            };
            put(
                &mut tags,
                Tag::GpuHotGap,
                hot && gap.is_some_and(|d| d >= GPU_HOT_GAP_C),
                format!(
                    "hotspot at its limit {:.0} °C above the edge temperature (>= {GPU_HOT_GAP_C} °C) [P]",
                    gap.unwrap_or(0.0)
                ),
            );
            // Item 411 (G-12): only while the card is busy, since cards slow the link at idle by design.
            let link = |v: Option<f64>, range: &std::ops::RangeInclusive<f64>| {
                finite(v).filter(|x| range.contains(x))
            };
            let slow = match (
                link(g.pcie_gen, &PCIE_GENERATIONS),
                link(g.pcie_gen_max, &PCIE_GENERATIONS),
                link(g.pcie_width, &PCIE_WIDTHS),
                link(g.pcie_width_max, &PCIE_WIDTHS),
            ) {
                (Some(generation), Some(gen_max), Some(width), Some(width_max)) => {
                    generation <= gen_max
                        && width <= width_max
                        && (generation < gen_max || width < width_max)
                }
                _ => false,
            };
            put(
                &mut tags,
                Tag::PcieSlow,
                ti.gpu_on.contains(&g.adapter) && slow,
                format!(
                    "PCIe link generation {} x{} below the card's and the system's {} x{} while GPU is ON",
                    g.pcie_gen.unwrap_or(0.0),
                    g.pcie_width.unwrap_or(0.0),
                    g.pcie_gen_max.unwrap_or(0.0),
                    g.pcie_width_max.unwrap_or(0.0)
                ),
            );
            if ratio(g.util_video_codec).is_some_and(|v| v >= ENCODER_BUSY) {
                encoder_now = true;
            }
            put(
                &mut tags,
                Tag::VramBw,
                ti.gpu_on.contains(&g.adapter)
                    && ratio(g.mem_activity).is_some_and(|a| a >= VRAM_BW_ACTIVITY),
                format!("memory activity >= {VRAM_BW_ACTIVITY} while GPU is ON [P]"),
            );
        }
        self.encoder_run = if encoder_now {
            self.encoder_run.saturating_add(1)
        } else {
            0
        };
        put(
            &mut tags,
            Tag::EncoderBound,
            self.encoder_run >= ENCODER_SECONDS,
            format!(
                "VideoCodec >= {ENCODER_BUSY} for {} s [P]",
                self.encoder_run
            ),
        );
        let stutter = ti.ctx.frames.is_some_and(|f| f.stutter());
        put(
            &mut tags,
            Tag::Stutter,
            stutter,
            "frame-time p99 / p50 >= 2 [P]".into(),
        );
        put(
            &mut tags,
            Tag::VsyncQuantised,
            ti.capped.limited_gpu || ti.capped.limited_cpu,
            format!(
                "F {:.2} ms quantised to n = {} with {} > T [P]",
                ti.capped.f.unwrap_or(0.0),
                ti.capped.n.unwrap_or(0),
                if ti.capped.limited_gpu { "G" } else { "C" }
            ),
        );
        for &(adapter, v, spill) in ti.vram {
            put(
                &mut tags,
                Tag::Spill,
                spill,
                format!("VRAM[{adapter}] spills to system memory [P]"),
            );
            put(
                &mut tags,
                Tag::VramFull,
                !spill && v.is_some_and(|v| v >= VRAM_FULL),
                format!(
                    "VRAM[{adapter}] v {:.3} >= {VRAM_FULL} without spill [P]",
                    v.unwrap_or(0.0)
                ),
            );
        }

        // Disks.
        if self.smr.len() < inv.disks.len() {
            self.smr.resize(inv.disks.len(), SmrState::default());
            self.prev_nvme_events.resize(inv.disks.len(), None);
        }
        let mut seen = vec![false; inv.disks.len()];
        for d in &input.disks {
            let Some(info) = inv.disks.get(d.disk) else {
                continue;
            };
            if let Some(s) = seen.get_mut(d.disk) {
                *s = true;
            }
            if info.class == DiskClass::Hdd
                && let Some(st) = self.smr.get_mut(d.disk)
            {
                let w = finite(d.write_bytes_per_s);
                let busy = ratio(d.busy).is_some_and(|b| b >= SMR_BUSY);
                // 249 (AR-08): a run keeps going through busy seconds that still write at a low rate (the cliff
                // itself), and only a fast second starts one.
                let keeps = st.run_secs > 0 && busy && w.is_some_and(|w| w >= SMR_KEEP_BYTES_PER_S);
                if w.is_some_and(|w| w >= SMR_RUN_BYTES_PER_S) || keeps {
                    st.run_secs = st.run_secs.saturating_add(1);
                    if st.first_writes.len() < SMR_BASELINE_SECONDS
                        && w.is_some_and(|w| w >= SMR_RUN_BYTES_PER_S)
                    {
                        st.first_writes.extend(w);
                    }
                    let b0 = p90(&st.first_writes);
                    let reads_low =
                        finite(d.read_bytes_per_s).is_none_or(|r| r < SMR_READ_MAX_BYTES_PER_S);
                    let hit = matches!((w, b0), (Some(w), Some(b0)) if w < SMR_DROP_RATIO * b0)
                        && busy
                        && reads_low
                        && (finite(d.write_latency_ms).is_some_and(|l| l >= SMR_WRITE_LATENCY_MS)
                            || finite(d.queue).is_some_and(|q| q >= SMR_QUEUE));
                    st.window.push_back(hit);
                    while st.window.len() > SMR_WINDOW {
                        st.window.pop_front();
                    }
                } else {
                    *st = SmrState::default();
                }
                let hits = st.window.iter().filter(|h| **h).count();
                put(
                    &mut tags,
                    Tag::SmrCliff,
                    st.run_secs >= SMR_RUN_SECONDS && hits >= SMR_HITS,
                    format!(
                        "Disk {} write run {} s, {hits} of the last {SMR_WINDOW} samples below {SMR_DROP_RATIO} x B0 [P]",
                        d.disk, st.run_secs
                    ),
                );
                put(
                    &mut tags,
                    Tag::StutterDisk,
                    stutter
                        && finite(d.read_latency_ms).is_some_and(|l| l >= STUTTER_DISK_LATENCY_MS),
                    format!(
                        "stutter with Disk {} read latency >= {STUTTER_DISK_LATENCY_MS} ms [P]",
                        d.disk
                    ),
                );
            }
            if info.class == DiskClass::Nvme {
                let prev = self.prev_nvme_events.get(d.disk).copied().flatten();
                let rising = matches!((prev, d.nvme_thermal_events), (Some(a), Some(b)) if b > a);
                if d.nvme_thermal_events.is_some()
                    && let Some(p) = self.prev_nvme_events.get_mut(d.disk)
                {
                    *p = d.nvme_thermal_events;
                }
                let hot = matches!((finite(d.composite_c), temperature_limit_c(d.wctemp_c)),
                    (Some(t), Some(w)) if t >= w - NVME_THERMAL_MARGIN_C);
                // 249 (AR-08): the mapper does not read WCTEMP (`wctemp_c` is `None`), so in practice the tag rests on
                // the thermal-management counters; the explanation names the temperature test only when it ran.
                put(
                    &mut tags,
                    Tag::NvmeThermal,
                    rising || hot,
                    if d.wctemp_c.is_some() {
                        format!(
                            "Disk {} thermal-management counters rose or composite >= WCTEMP - \
                             {NVME_THERMAL_MARGIN_C} °C [P]",
                            d.disk
                        )
                    } else {
                        format!(
                            "Disk {} thermal-management counters rose (WCTEMP not read) [P]",
                            d.disk
                        )
                    },
                );
            }
        }
        for (i, s) in seen.iter().enumerate() {
            if !s && let Some(st) = self.smr.get_mut(i) {
                *st = SmrState::default();
            }
        }

        // Network.
        let vr = ti.ctx.workload.is_some_and(|w| w.workload == Workload::Vr);
        for n in &input.nets {
            let Some(info) = inv.nets.get(n.interface) else {
                continue;
            };
            let sent = finite(n.segments_sent_per_s);
            let re = finite(n.segments_retransmitted_per_s);
            put(
                &mut tags,
                Tag::Retrans,
                matches!((re, sent), (Some(r), Some(s)) if s > 0.0 && r / s >= RETRANS_RATIO),
                format!("retransmitted / sent >= {RETRANS_RATIO} [P]"),
            );
            let on = ti.net_on.contains(&n.interface);
            if info.kind == NetKind::Wifi {
                let weak = finite(n.rssi_dbm).is_some_and(|r| r < WIFI_RSSI_DBM)
                    || matches!((finite(n.phy_bps), info.phy_median_7d_bps),
                        (Some(p), Some(m)) if p < WIFI_PHY_RATIO * m);
                put(
                    &mut tags,
                    Tag::WifiDegraded,
                    on && weak,
                    format!(
                        "RSSI < {WIFI_RSSI_DBM} dBm or PHY < {WIFI_PHY_RATIO} x 7-day median during a NET episode [P]"
                    ),
                );
                put(
                    &mut tags,
                    Tag::AirLink,
                    vr && finite(n.tx_bytes_per_s).is_some_and(|t| t * 8.0 >= AIR_LINK_BPS),
                    "Wi-Fi tx >= 50 Mbit/s during VR [P]".into(),
                );
            }
            let thr = finite(n.rx_bytes_per_s)
                .unwrap_or(0.0)
                .max(finite(n.tx_bytes_per_s).unwrap_or(0.0))
                * 8.0;
            put(
                &mut tags,
                Tag::WanBound,
                on && finite(ti.ctx.wan_bps).is_some_and(|w| w > 0.0 && thr >= WAN_BOUND_RATIO * w),
                "throughput within 10 % of the WAN rate while NET is ON [P]".into(),
            );
        }
        (tags, why)
    }
}

/// PL1 and PL2 within [`PL1_BAND`] of each other: one limit (a common board profile sets both to the same value).
fn same_power_limit(pl1: Option<f64>, pl2: Option<f64>) -> bool {
    matches!((pl1, pl2), (Some(a), Some(b)) if (a - b).abs() <= PL1_BAND * a)
}

/// The PL1 or PL2 bit inferred where the processor reported a power limit without naming it (no limit reasons,
/// 0x64F, on this model): PL1 when package power is within ± [`PL1_BAND`] of PL1, PL2 when it is ≥
/// [`POWER_LIMIT_RATIO`] × PL2 (cpu-support.md §6.3); with PL1 and PL2 the same limit, PL1 only (N3C-F07). 0 for a
/// sample that names its limit or reports none. `pl1` and `pl2` are positive when given.
fn infer_power_limit(bits: u32, pkg: Option<f64>, pl1: Option<f64>, pl2: Option<f64>) -> u32 {
    let unnamed = bits & throttle::POWER != 0 && bits & (throttle::PL1 | throttle::PL2) == 0;
    let Some(p) = pkg.filter(|_| unnamed) else {
        return 0;
    };
    let at_pl1 = pl1.is_some_and(|l| (p - l).abs() <= PL1_BAND * l);
    let at_pl2 = pl2.is_some_and(|l| p >= POWER_LIMIT_RATIO * l);
    if same_power_limit(pl1, pl2) {
        return if at_pl1 || at_pl2 { throttle::PL1 } else { 0 };
    }
    let mut out = 0;
    if at_pl1 {
        out |= throttle::PL1;
    }
    if at_pl2 {
        out |= throttle::PL2;
    }
    out
}

/// The busy of the P-class and E-class groups of a hybrid part, means weighted by the groups' logical processors, and
/// the share of the P-core logical processors unparked (cpu-support.md §6.1).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct HybridBusy {
    p_busy: f64,
    e_busy: f64,
    p_unparked: f64,
}

/// [`HybridBusy`] when every group has its EfficiencyClass fact, a busy value and an unparked share, and the groups
/// have more than one class (the highest is the P class); `None` otherwise: without the group facts the tag never
/// fires.
fn hybrid_busy(input: &SecondInput, inv: &crate::inventory::Inventory) -> Option<HybridBusy> {
    let n = inv.ccds.len();
    if input.cpu.ccd_busy.len() != n || input.cpu.ccd_unparked.len() != n {
        return None;
    }
    let classes: Vec<u8> = inv
        .ccds
        .iter()
        .map(|c| c.efficiency_class)
        .collect::<Option<Vec<u8>>>()?;
    let top = *classes.iter().max()?;
    if classes.iter().all(|c| *c == top) {
        return None;
    }
    let mean = |p: bool, values: &[f64]| -> Option<f64> {
        let (mut sum, mut lps) = (0.0, 0.0);
        for ((c, info), v) in classes.iter().zip(&inv.ccds).zip(values) {
            if (*c == top) == p && v.is_finite() {
                sum += v * f64::from(info.lps);
                lps += f64::from(info.lps);
            }
        }
        (lps > 0.0).then(|| sum / lps)
    };
    Some(HybridBusy {
        p_busy: mean(true, &input.cpu.ccd_busy)?,
        e_busy: mean(false, &input.cpu.ccd_busy)?,
        p_unparked: mean(true, &input.cpu.ccd_unparked)?,
    })
}

/// The busy of each CCD when an AMD part with ≥ 2 CCDs (kind facts `ccd`) and no V-Cache CCD runs a game spread over
/// them: every CCD ≥ [`SPLIT_MIN_BUSY`], the least busy ≥ [`SPLIT_BALANCE`] × the busiest. Never without the group
/// facts, and never with a V-Cache CCD (`x3d_misplaced` has those parts).
fn ccd_split(input: &SecondInput, inv: &crate::inventory::Inventory) -> Option<Vec<f64>> {
    let amd = inv.cpu.vendor == Some(crate::advice::cpus::CpuVendor::Amd);
    let ccds = inv.ccds.len() >= 2
        && inv
            .ccds
            .iter()
            .all(|c| c.kind == Some(crate::inventory::GroupKind::Ccd));
    if !amd || !ccds || inv.vcache_split().is_some() || input.cpu.ccd_busy.len() != inv.ccds.len() {
        return None;
    }
    let busy = &input.cpu.ccd_busy;
    if busy.iter().any(|b| !b.is_finite()) {
        return None;
    }
    let max = busy.iter().copied().fold(f64::MIN, f64::max);
    let min = busy.iter().copied().fold(f64::MAX, f64::min);
    (min >= SPLIT_MIN_BUSY && min >= SPLIT_BALANCE * max).then(|| busy.clone())
}

fn bg_spinner(top: Option<&TopThread>) -> bool {
    top.is_some_and(|t| t.t >= SATURATED_THREAD && t.w < 1.0)
}

/// A CCD without V-Cache is not parked and is busy ≥ 2 × the V-Cache CCD (X3D-PLACEMENT). Never without a V-Cache
/// CCD in the inventory (a non-X3D or symmetric part, or no L3 facts).
fn ccd_misplaced(input: &SecondInput, inv: &crate::inventory::Inventory) -> bool {
    let Some((v, others)) = inv.vcache_split() else {
        return false;
    };
    let Some(bv) = input.cpu.ccd_busy.get(v).copied().filter(|b| b.is_finite()) else {
        return false;
    };
    others.iter().any(|&o| {
        let parked = input.cpu.ccd_parked.get(o).copied().unwrap_or(false);
        input
            .cpu
            .ccd_busy
            .get(o)
            .copied()
            .filter(|b| b.is_finite())
            .is_some_and(|bo| !parked && bo > 0.0 && bo >= X3D_CCD_RATIO * bv)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::Inventory;
    use crate::signals::{DiskSignals, SdkSignals};
    use perfy_model::time::Timestamp;

    fn run(
        state: &mut TagState,
        input: &SecondInput,
        inv: &Inventory,
        cpu_all: Option<f64>,
    ) -> Tags {
        run_why(state, input, inv, cpu_all).0
    }

    /// [`run`] with the Explain lines.
    fn run_why(
        state: &mut TagState,
        input: &SecondInput,
        inv: &Inventory,
        cpu_all: Option<f64>,
    ) -> (Tags, Vec<String>) {
        let ctx = ScoreContext {
            inv,
            wan_bps: None,
            workload: None,
            frames: None,
            frames_applicable: false,
            vram: &[],
            render_gpu: inv.dgpu(),
            model_gpu: inv.dgpu(),
        };
        let capped = CappedTest::default();
        let ti = TagInputs {
            input,
            ctx: &ctx,
            top: None,
            cpu_all_smoothed: cpu_all,
            capped: &capped,
            vram: &[],
            gpu_on: &[],
            net_on: &[],
        };
        state.evaluate(&ti)
    }

    fn sdk_input(ppt: f64, tctl: f64) -> SecondInput {
        let mut i = SecondInput::empty(Timestamp::from_secs(1));
        i.cpu.sdk = Some(SdkSignals {
            ppt_w: Some(ppt),
            ppt_limit_w: Some(200.0),
            tdc_a: Some(140.0),
            tdc_limit_a: Some(160.0),
            edc_a: Some(180.0),
            edc_limit_a: Some(225.0),
            tctl_c: Some(tctl),
            chtc_limit_c: None,
        });
        i
    }

    #[test]
    fn cpu_limit_tags_need_cpu_all_at_onset() {
        let inv = Inventory::reference_machine();
        let i = sdk_input(199.5, 88.0);
        let tags = run(&mut TagState::new(), &i, &inv, Some(1.0));
        assert!(tags.contains(Tag::PptLimit));
        assert!(!tags.contains(Tag::TdcLimit) && !tags.contains(Tag::EdcLimit));
        let tags = run(&mut TagState::new(), &i, &inv, Some(0.5));
        assert!(!tags.contains(Tag::PptLimit));
    }

    #[test]
    fn thermal_limit_needs_three_samples() {
        let inv = Inventory::reference_machine();
        let i = sdk_input(170.0, 95.0);
        let mut st = TagState::new();
        let seen: Vec<bool> = (0..4)
            .map(|_| run(&mut st, &i, &inv, Some(1.0)).contains(Tag::ThermalLimit))
            .collect();
        assert_eq!(seen, [false, false, true, true]);
    }

    /// The SDK's PPT limit without its PPT value: the RAPL package power against that measured limit.
    #[test]
    fn rapl_near_the_measured_ppt_limit_is_a_probable_power_limit() {
        let inv = Inventory::reference_machine();
        let mut i = SecondInput::empty(Timestamp::from_secs(1));
        i.cpu.sdk = Some(SdkSignals {
            ppt_limit_w: Some(200.0),
            ..SdkSignals::default()
        });
        i.cpu.package_power_w = Some(195.0);
        assert!(run(&mut TagState::new(), &i, &inv, Some(1.0)).contains(Tag::ProbablePowerLimit));
        i.cpu.package_power_w = Some(150.0);
        assert!(!run(&mut TagState::new(), &i, &inv, Some(1.0)).contains(Tag::ProbablePowerLimit));
    }

    /// N3C-F09 (BC-1505, the review's D6 case; option (a) of the review's question 2): AMD without the SDK, 150 W
    /// steady, the clock 5300 then 4800 MHz. The plateau rule still sets `probable_power_limit`, and its line says
    /// that without a package temperature it may be a temperature limit; with Tctl read below its limit (a value of
    /// the SDK without its PPT value) the line names a power limit only.
    #[test]
    fn a_plateau_without_a_temperature_says_power_or_temperature() {
        let inv = Inventory::reference_machine();
        let at_100 = |tctl: Option<f64>| {
            let mut st = TagState::new();
            let mut out = (Tags::EMPTY, Vec::new());
            for t in 0..=100 {
                let mut i = plateau_second(t, 150.0, if t < 10 { 5300.0 } else { 4800.0 });
                i.cpu.sdk = tctl.map(|c| SdkSignals {
                    tctl_c: Some(c),
                    ..SdkSignals::default()
                });
                out = run_why(&mut st, &i, &inv, Some(1.0));
            }
            let line = out
                .1
                .into_iter()
                .find(|w| w.starts_with("probable_power_limit"))
                .unwrap_or_default();
            (out.0.contains(Tag::ProbablePowerLimit), line)
        };
        let (on, line) = at_100(None);
        assert!(on, "the rule is kept without a temperature");
        assert!(
            line.ends_with(
                "; without a package temperature against its limit, a power or a temperature limit (inferred) [P]"
            ),
            "{line}"
        );
        let (on, line) = at_100(Some(70.0));
        assert!(on && !line.contains("temperature"), "{line}");
    }

    /// An all-core second of the plateau rule's tests: busy 1, the given power and clock, no SDK.
    fn plateau_second(t: i64, power: f64, mhz: f64) -> SecondInput {
        let mut i = SecondInput::empty(Timestamp::from_secs(t));
        i.cpu.busy = Some(1.0);
        i.cpu.package_power_w = Some(power);
        i.cpu.freq_mhz = Some(mhz);
        i
    }

    /// The seconds (from 0) at which `probable_power_limit` holds over a run of `n` seconds.
    fn plateau_seconds(inv: &Inventory, n: i64, f: impl Fn(i64) -> SecondInput) -> Vec<i64> {
        let mut st = TagState::new();
        (0..n)
            .filter(|&t| run(&mut st, &f(t), inv, Some(1.0)).contains(Tag::ProbablePowerLimit))
            .collect()
    }

    /// Regression (CS-F01, `probable_power_limit_needs_a_measured_limit_or_a_plateau`): an Intel all-core load at
    /// 240 W without limit data and with steady clocks gives no power tag (a 200 W prior used to set it); the
    /// same power with the clock 12 % below the episode's first 10 s does, after 10 + 20 s.
    #[test]
    fn probable_power_limit_needs_a_measured_limit_or_a_plateau() {
        let mut inv = Inventory::reference_machine();
        inv.cpu.vendor = Some(crate::advice::cpus::CpuVendor::Intel);
        assert!(plateau_seconds(&inv, 120, |t| plateau_second(t, 240.0, 5500.0)).is_empty());
        let drop = plateau_seconds(&inv, 120, |t| {
            plateau_second(t, 240.0, if t < 10 { 5500.0 } else { 4840.0 })
        });
        assert_eq!(drop.first(), Some(&29), "{drop:?}");
        assert_eq!(drop.len(), 120 - 29);
    }

    /// Thermal Velocity Boost (one or two bins, 2-4 %) and power that keeps moving are not a plateau; neither is a
    /// load with u < .9 or a package near its temperature limit.
    #[test]
    fn small_clock_steps_moving_power_light_load_and_heat_are_not_a_plateau() {
        let inv = Inventory::reference_machine();
        let low = |t: i64| if t < 15 { 5500.0 } else { 4840.0 };
        assert!(
            plateau_seconds(&inv, 120, |t| plateau_second(
                t,
                240.0,
                if t < 15 { 5500.0 } else { 5335.0 }
            ))
            .is_empty(),
            "TVB, 3 %"
        );
        assert!(
            plateau_seconds(&inv, 120, |t| plateau_second(
                t,
                if t % 2 == 0 { 200.0 } else { 240.0 },
                low(t)
            ))
            .is_empty(),
            "power varies by 9 %"
        );
        assert!(
            plateau_seconds(&inv, 120, |t| {
                let mut i = plateau_second(t, 240.0, low(t));
                i.cpu.busy = Some(0.85);
                i
            })
            .is_empty(),
            "u < .9"
        );
        assert!(
            plateau_seconds(&inv, 120, |t| {
                let mut i = plateau_second(t, 240.0, low(t));
                i.cpu.sdk = Some(SdkSignals {
                    tctl_c: Some(91.0),
                    ..SdkSignals::default()
                });
                i
            })
            .is_empty(),
            "Tctl 91 °C within 5 °C of TjMax 95 °C: a thermal plateau"
        );
    }

    /// The reference clock is the median of the episode's first 10 s; it restarts with the episode, and missing,
    /// NaN or too few readings give none.
    #[test]
    fn the_episode_clock_is_the_median_of_the_first_ten_seconds() {
        let mut c = EpisodeClock::default();
        for f in [
            5000.0, 5600.0, 5200.0, 5400.0, 5300.0, 5100.0, 5500.0, 5250.0, 5350.0, 5450.0,
        ] {
            c.observe(true, Some(f));
            assert_eq!(
                c.reference_mhz(),
                None,
                "not before the first 10 s are over"
            );
        }
        c.observe(true, Some(1000.0));
        assert_eq!(c.reference_mhz(), Some(5325.0));
        assert_eq!(c.seconds(), 11);
        c.observe(false, Some(5000.0));
        assert_eq!((c.seconds(), c.reference_mhz()), (0, None));
        let mut sparse = EpisodeClock::default();
        for f in [
            Some(5000.0),
            None,
            Some(f64::NAN),
            Some(-1.0),
            Some(5200.0),
            None,
            None,
            None,
            None,
            Some(1.0),
            Some(5100.0),
        ] {
            sparse.observe(true, f);
        }
        assert_eq!(
            sparse.reference_mhz(),
            None,
            "three readings of the first ten"
        );
    }

    /// COOLING-REF (DEC-152): `clock_deficit` compares the clock with the episode's first 10 s; a steady clock at
    /// the limit, a missing or NaN frequency and the episode's first seconds give none.
    #[test]
    fn the_clock_deficit_is_measured_against_the_episodes_first_seconds() {
        let inv = Inventory::reference_machine();
        let deficit = |f: &dyn Fn(i64) -> Option<f64>| -> Vec<i64> {
            let mut st = TagState::new();
            (0..40)
                .filter(|&t| {
                    let mut i = plateau_second(t, 170.0, 0.0);
                    i.cpu.freq_mhz = f(t);
                    run(&mut st, &i, &inv, Some(1.0)).contains(Tag::ClockDeficit)
                })
                .collect()
        };
        assert!(deficit(&|_| Some(5400.0)).is_empty(), "a steady clock");
        assert_eq!(
            deficit(&|t| Some(if t < 15 { 5400.0 } else { 4800.0 })),
            (15..40).collect::<Vec<_>>(),
            "11 % below the first 10 s"
        );
        assert!(
            deficit(&|t| Some(if t < 15 { 5400.0 } else { 4900.0 })).is_empty(),
            "9 % is not a deficit"
        );
        assert!(deficit(&|_| None).is_empty());
        assert!(deficit(&|t| (t >= 15).then_some(f64::NAN).or(Some(5400.0))).is_empty());
        assert!(
            deficit(&|t| Some(if t < 5 { 5400.0 } else { 4800.0 })).is_empty(),
            "the drop inside the first 10 s lowers the reference itself"
        );
    }

    /// N3C-F01 (BC-1500): in a recompute, the CPU_ALL run under way at the first evaluated second takes the reference
    /// stored with the labels (its first seconds lie before the range: the online classifier saw 5400 MHz there) and
    /// says so; after an IDLE second the next run is seen from its start and computes its own, whatever is stored.
    #[test]
    fn a_run_under_way_when_a_recompute_starts_takes_the_stored_reference() {
        let inv = Inventory::reference_machine();
        let second = |t: i64, mhz: f64| {
            let mut i = plateau_second(t, 170.0, mhz);
            i.cpu.stored_reference_mhz = Some(Some(5400.0));
            i
        };
        let mut st = TagState::new();
        let (tags, why) = run_why(&mut st, &second(0, 4800.0), &inv, Some(1.0));
        assert!(tags.contains(Tag::ClockDeficit), "{why:?}");
        assert!(
            why.iter().any(|w| w.starts_with(
                "clock_deficit: 4800 MHz < 0.9 x 5400 MHz, the median of this all-core run's first 10 s, \
                 stored with the labels (the run was under way when the recomputed range began)"
            )),
            "{why:?}"
        );
        assert_eq!(st.reference_mhz(), Some(5400.0));
        st.evaluate_idle(&SecondInput::empty(Timestamp::from_secs(1)), None);
        assert_eq!(st.reference_mhz(), None);
        let later: Vec<i64> = (2..40)
            .filter(|&t| {
                run(&mut st, &second(t, 4800.0), &inv, Some(1.0)).contains(Tag::ClockDeficit)
            })
            .collect();
        assert!(later.is_empty(), "its own first 10 s: {later:?}");
        assert_eq!(st.reference_mhz(), Some(4800.0));
        // Online (nothing stored), the same run computes its reference from the seconds it saw.
        let mut online = TagState::new();
        for t in 0..20 {
            run(
                &mut online,
                &plateau_second(t, 170.0, 4800.0),
                &inv,
                Some(1.0),
            );
        }
        assert_eq!(online.reference_mhz(), Some(4800.0));
    }

    /// The seconds (of 60) at which `clock_deficit` holds in a replay of an all-core run at 4800 MHz whose online
    /// reference was 5400 MHz; `gate` is the replay's smoothed CPU_ALL score at each second, `stored` the value of
    /// `stored_reference_mhz` at each.
    fn replayed_deficit(
        gate: impl Fn(i64) -> f64,
        stored: Option<Option<f64>>,
    ) -> (Vec<i64>, Option<f64>) {
        let inv = Inventory::reference_machine();
        let mut st = TagState::new();
        let seconds = (0..60)
            .filter(|&t| {
                let mut i = plateau_second(t, 170.0, 4800.0);
                i.cpu.stored_reference_mhz = stored;
                run(&mut st, &i, &inv, Some(gate(t))).contains(Tag::ClockDeficit)
            })
            .collect();
        (seconds, st.reference_mhz())
    }

    /// N3K-F01 (BC-1500, the review's K1 case): a replay whose first evaluated seconds are not yet in the run
    /// (a cold smoothed score below .6) still takes the stored reference for the run that follows; the only second
    /// without `clock_deficit` is the one the gate holds shut.
    #[test]
    fn a_run_that_starts_in_the_first_seconds_of_a_replay_takes_the_stored_reference() {
        let steady = replayed_deficit(|_| 1.0, Some(Some(5400.0)));
        assert_eq!(steady, ((0..60).collect(), Some(5400.0)), "no dip");
        for dip in 1..=4 {
            let (seconds, reference) =
                replayed_deficit(|t| if t < dip { 0.5 } else { 1.0 }, Some(Some(5400.0)));
            assert_eq!(seconds, (dip..60).collect::<Vec<_>>(), "dip of {dip} s");
            assert_eq!(reference, Some(5400.0), "dip of {dip} s");
        }
        // A run that starts after the first SMOOTHING_WINDOW seconds is seen from its start: its own reference.
        let (late, reference) =
            replayed_deficit(|t| if t < 5 { 0.5 } else { 1.0 }, Some(Some(5400.0)));
        assert!(late.is_empty(), "{late:?}");
        assert_eq!(reference, Some(4800.0));
    }

    /// N3K-F01: without the series (labels of older builds, `None`) the replay rebuilds the reference from its own
    /// first 10 s as before, dip or not; with the series but no reference for the second (`Some(None)`: the online
    /// classifier had fewer than 5 clock readings) it has none, however many readings the replay has.
    #[test]
    fn a_label_without_a_stored_reference_is_told_from_a_missing_series() {
        for dip in [0, 1] {
            let (seconds, reference) = replayed_deficit(|t| if t < dip { 0.5 } else { 1.0 }, None);
            assert!(seconds.is_empty(), "no series, dip {dip}: {seconds:?}");
            assert_eq!(reference, Some(4800.0), "no series, dip {dip}");
            let (seconds, reference) =
                replayed_deficit(|t| if t < dip { 0.5 } else { 1.0 }, Some(None));
            assert!(seconds.is_empty(), "no reference, dip {dip}: {seconds:?}");
            assert_eq!(reference, None, "no reference, dip {dip}");
        }
    }

    fn msr_second(bits: u32, pkg: f64) -> SecondInput {
        let mut i = SecondInput::empty(Timestamp::from_secs(1));
        i.cpu.package_power_w = Some(pkg);
        i.cpu.msr = Some(crate::signals::MsrSignals {
            throttle: Some(bits),
            pl1_w: Some(125.0),
            pl2_w: Some(253.0),
            ..crate::signals::MsrSignals::default()
        });
        i
    }

    fn seen(inv: &Inventory, i: &SecondInput, gate: Option<f64>, tag: Tag) -> Vec<bool> {
        let mut st = TagState::new();
        (0..4)
            .map(|_| run(&mut st, i, inv, gate).contains(tag))
            .collect()
    }

    /// cpu-support.md §6.3: PL1, PL2 and current limits from their bits in 3 of the last 5 samples, gated on CPU_ALL;
    /// without the limit reasons the unnamed power bit counts with package power at PL1 or PL2.
    #[test]
    fn intel_limit_tags_come_from_their_bits() {
        let inv = Inventory::reference_machine();
        let on = [false, false, true, true];
        assert_eq!(
            seen(
                &inv,
                &msr_second(throttle::PL1, 90.0),
                Some(1.0),
                Tag::Pl1Limit
            ),
            on
        );
        assert_eq!(
            seen(
                &inv,
                &msr_second(throttle::PL1, 90.0),
                Some(0.5),
                Tag::Pl1Limit
            ),
            [false; 4]
        );
        assert_eq!(
            seen(
                &inv,
                &msr_second(throttle::PL2, 250.0),
                Some(1.0),
                Tag::Pl2Limit
            ),
            on
        );
        assert_eq!(
            seen(
                &inv,
                &msr_second(throttle::CURRENT, 200.0),
                Some(1.0),
                Tag::CurrentLimit
            ),
            on
        );
        let unnamed = msr_second(throttle::POWER, 126.0);
        assert_eq!(
            seen(&inv, &unnamed, Some(1.0), Tag::Pl1Limit),
            on,
            "126 W within 3 % of PL1 125 W"
        );
        assert_eq!(seen(&inv, &unnamed, Some(1.0), Tag::Pl2Limit), [false; 4]);
        assert_eq!(
            seen(
                &inv,
                &msr_second(throttle::POWER, 250.0),
                Some(1.0),
                Tag::Pl2Limit
            ),
            on,
            "250 W >= .97 x PL2 253 W"
        );
        assert_eq!(
            seen(
                &inv,
                &msr_second(throttle::POWER, 180.0),
                Some(1.0),
                Tag::Pl1Limit
            ),
            [false; 4],
            "a power limit at neither: not named"
        );
        assert_eq!(
            seen(
                &inv,
                &msr_second(throttle::POWER | throttle::PL2, 126.0),
                Some(1.0),
                Tag::Pl1Limit
            ),
            [false; 4],
            "the limit reasons name PL2"
        );
    }

    /// PROCHOT without the processor's own thermal bit: the board slows it; not gated on CPU_ALL.
    #[test]
    fn prochot_needs_the_board_bit_without_the_thermal_bit() {
        let inv = Inventory::reference_machine();
        let on = [false, false, true, true];
        assert_eq!(
            seen(
                &inv,
                &msr_second(throttle::PROCHOT, 60.0),
                None,
                Tag::Prochot
            ),
            on
        );
        assert_eq!(
            seen(
                &inv,
                &msr_second(throttle::PROCHOT | throttle::THERMAL, 60.0),
                None,
                Tag::Prochot
            ),
            [false; 4]
        );
    }

    /// The hybrid busy needs every group's class fact and more than one class; it weights the groups by their
    /// logical processors.
    #[test]
    fn hybrid_busy_weights_the_groups_by_their_processors() {
        use crate::inventory::{CcdInfo, GroupKind};
        let mut inv = Inventory::reference_machine();
        let group = |kind, class, lps| CcdInfo {
            vcache: false,
            kind: Some(kind),
            efficiency_class: Some(class),
            lps,
        };
        inv.ccds = vec![
            group(GroupKind::PCores, 1, 16),
            group(GroupKind::ECluster, 0, 4),
            group(GroupKind::ECluster, 0, 4),
        ];
        let mut i = SecondInput::empty(Timestamp::from_secs(1));
        i.cpu.ccd_busy = vec![0.2, 0.6, 0.8];
        i.cpu.ccd_unparked = vec![0.5, 1.0, 1.0];
        let h = hybrid_busy(&i, &inv).unwrap();
        assert!(
            (h.p_busy - 0.2).abs() < 1e-9 && (h.e_busy - 0.7).abs() < 1e-9,
            "{h:?}"
        );
        assert_eq!(h.p_unparked, 0.5);
        inv.ccds[1].efficiency_class = None;
        assert_eq!(hybrid_busy(&i, &inv), None, "a class fact missing");
        assert_eq!(
            hybrid_busy(&i, &Inventory::reference_machine()),
            None,
            "one class"
        );
        i.cpu.ccd_unparked.clear();
        assert_eq!(hybrid_busy(&i, &inv), None);
    }

    /// CS-F02: without the SDK's cHTC limit the model's TjMax of the facts table is the limit; without either the
    /// temperature alone sets no thermal tag.
    #[test]
    fn thermal_limit_takes_the_facts_tjmax_and_never_a_constant() {
        let mut inv = Inventory::reference_machine();
        inv.cpu.tjmax_c = Some(89.0);
        let mut i = sdk_input(170.0, 88.0);
        let seen = |inv: &Inventory, i: &SecondInput| {
            let mut st = TagState::new();
            (0..4)
                .map(|_| run(&mut st, i, inv, Some(1.0)).contains(Tag::ThermalLimit))
                .collect::<Vec<bool>>()
        };
        assert_eq!(
            seen(&inv, &i),
            [false, false, true, true],
            "7800X3D TjMax 89 °C"
        );
        inv.cpu.tjmax_c = None;
        assert_eq!(seen(&inv, &i), [false; 4]);
        if let Some(s) = i.cpu.sdk.as_mut() {
            s.chtc_limit_c = Some(90.0);
            s.tctl_c = Some(95.0);
        }
        assert_eq!(
            seen(&inv, &i),
            [false, false, true, true],
            "the SDK's cHTC first"
        );
    }

    /// N3C-F04 (BC-1501, the review's D2 case): a temperature limit outside 50-150 °C is no limit and the next
    /// source counts. Tctl 55 °C with a cHTC of 0 °C set `thermal_limit` in 58 of 60 seconds; now TjMax 95 °C
    /// decides, and without TjMax nothing does. A 200 °C cHTC falls back the same way; a GPU hotspot limit and an
    /// NVMe WCTEMP of 0 °C set no thermal tag.
    #[test]
    fn an_implausible_temperature_limit_is_no_limit() {
        let thermal_seconds = |inv: &Inventory, chtc: f64, tctl: f64| {
            let mut i = sdk_input(170.0, tctl);
            if let Some(s) = i.cpu.sdk.as_mut() {
                s.chtc_limit_c = Some(chtc);
            }
            let mut st = TagState::new();
            (0..60)
                .filter(|_| run(&mut st, &i, inv, Some(1.0)).contains(Tag::ThermalLimit))
                .count()
        };
        let mut inv = Inventory::reference_machine();
        assert_eq!(thermal_seconds(&inv, 0.0, 55.0), 0, "D2: TjMax 95 °C");
        assert_eq!(thermal_seconds(&inv, 200.0, 94.0), 58, "TjMax 95 °C");
        assert_eq!(thermal_seconds(&inv, 90.0, 89.0), 58, "a plausible cHTC");
        inv.cpu.tjmax_c = Some(0.0);
        assert_eq!(thermal_seconds(&inv, 0.0, 55.0), 0, "no plausible limit");
        // Intel: a 0 °C limit is no limit, so the plateau rule's temperature test uses TjMax (100 °C here).
        let mut intel = Inventory::reference_machine();
        intel.cpu.tjmax_c = Some(100.0);
        let mut i = SecondInput::empty(Timestamp::from_secs(1));
        i.cpu.msr = Some(crate::signals::MsrSignals {
            package_temp_c: Some(97.0),
            temp_limit_c: Some(0.0),
            ..crate::signals::MsrSignals::default()
        });
        assert_eq!(package_temperature(&i, &intel), (Some(97.0), Some(100.0)));
        // A GPU hotspot limit and an NVMe WCTEMP of 0 °C.
        let mut g = SecondInput::empty(Timestamp::from_secs(1));
        let dgpu = inv.dgpu().expect("a discrete GPU");
        g.gpus.push(crate::signals::GpuSignals {
            adapter: dgpu,
            hotspot_c: Some(60.0),
            hotspot_limit_c: Some(0.0),
            ..crate::signals::GpuSignals::default()
        });
        g.disks.push(DiskSignals {
            disk: 0,
            composite_c: Some(40.0),
            wctemp_c: Some(0.0),
            ..DiskSignals::default()
        });
        let tags = run(&mut TagState::new(), &g, &inv, None);
        assert!(
            !tags.contains(Tag::Thermal) && !tags.contains(Tag::NvmeThermal),
            "{tags}"
        );
    }

    /// N3C-F05 (BC-1501): a clock of 0 MHz, a negative one or one above 20 GHz is no reading for `clock_deficit`,
    /// the plateau rule and the episode clock, as for the cross scan.
    #[test]
    fn an_absurd_clock_is_no_reading() {
        let inv = Inventory::reference_machine();
        for bad in [0.0, -5.0, 25_000.0] {
            let mut st = TagState::new();
            let tags: Vec<Tags> = (0..60)
                .map(|t| {
                    let mhz = if t < 15 || t % 2 == 0 { 5400.0 } else { bad };
                    run(&mut st, &plateau_second(t, 170.0, mhz), &inv, Some(1.0))
                })
                .collect();
            assert!(
                tags.iter()
                    .all(|t| !t.contains(Tag::ClockDeficit) && !t.contains(Tag::ProbablePowerLimit)),
                "{bad} MHz"
            );
            assert_eq!(st.reference_mhz(), Some(5400.0), "{bad} MHz");
            let mut c = EpisodeClock::default();
            for k in 0..11 {
                c.observe(true, Some(if k % 2 == 0 { 5000.0 } else { bad }));
            }
            assert_eq!(
                c.reference_mhz(),
                Some(5000.0),
                "{bad} MHz in the first 10 s"
            );
        }
    }

    /// Intel: the processor's own thermal bit in 3 of the last 5 samples, gated on CPU_ALL; the package temperature
    /// alone sets nothing.
    #[test]
    fn intel_thermal_limit_comes_from_the_throttle_bit() {
        let inv = Inventory::reference_machine();
        let second = |bits: Option<u32>| {
            let mut i = SecondInput::empty(Timestamp::from_secs(1));
            i.cpu.msr = Some(crate::signals::MsrSignals {
                package_temp_c: Some(100.0),
                temp_limit_c: Some(100.0),
                throttle: bits,
                ..crate::signals::MsrSignals::default()
            });
            i
        };
        let mut st = TagState::new();
        let seen: Vec<bool> = [Some(1), Some(0), Some(1), None, Some(1), Some(0), Some(0)]
            .into_iter()
            .map(|b| run(&mut st, &second(b), &inv, Some(1.0)).contains(Tag::ThermalLimit))
            .collect();
        assert_eq!(seen, [false, false, false, false, true, false, false]);
        let mut st = TagState::new();
        let gated: Vec<bool> = (0..5)
            .map(|_| run(&mut st, &second(Some(1)), &inv, Some(0.5)).contains(Tag::ThermalLimit))
            .collect();
        assert_eq!(gated, [false; 5]);
    }

    /// BC-312 (LUI-13): the live capture of 2026-10-09 had 617 s of `paging` at 3 863 pages/s on average with
    /// 33.9 of 66.1 GB available (a .51) and the page file 1.9 % used: file-backed reads, not memory pressure.
    #[test]
    fn paging_needs_physical_memory_pressure() {
        let inv = Inventory::reference_machine();
        let mut i = SecondInput::empty(Timestamp::from_secs(1));
        i.mem.pages_input_per_s = Some(3863.0);
        i.mem.available = Some(0.51);
        assert!(!run(&mut TagState::new(), &i, &inv, None).contains(Tag::Paging));
        i.mem.available = None;
        assert!(!run(&mut TagState::new(), &i, &inv, None).contains(Tag::Paging));
        i.mem.available = Some(0.06);
        assert!(run(&mut TagState::new(), &i, &inv, None).contains(Tag::Paging));
        i.mem.pages_input_per_s = Some(100.0);
        assert!(!run(&mut TagState::new(), &i, &inv, None).contains(Tag::Paging));
    }

    #[test]
    fn pagefile_growth_is_a_commit_limit_increase() {
        let inv = Inventory::reference_machine();
        let mut st = TagState::new();
        let mut i = SecondInput::empty(Timestamp::from_secs(1));
        i.mem.commit_limit_bytes = Some(100);
        assert!(!run(&mut st, &i, &inv, None).contains(Tag::PagefileGrew));
        i.mem.commit_limit_bytes = Some(200);
        assert!(run(&mut st, &i, &inv, None).contains(Tag::PagefileGrew));
        assert!(!run(&mut st, &i, &inv, None).contains(Tag::PagefileGrew));
    }

    #[test]
    fn smr_cliff_appears_twenty_samples_into_the_drop() {
        let inv = Inventory::reference_machine();
        let mut st = TagState::new();
        let mut first = None;
        for t in 0..120 {
            let mut i = SecondInput::empty(Timestamp::from_secs(t));
            let (w, b, q, l) = if t < 60 {
                (180e6, 0.98, 1.5, 20.0)
            } else {
                (25e6, 1.0, 8.0, 350.0)
            };
            i.disks.push(DiskSignals {
                disk: 1,
                write_bytes_per_s: Some(w),
                busy: Some(b),
                queue: Some(q),
                write_latency_ms: Some(l),
                ..DiskSignals::default()
            });
            if first.is_none() && run(&mut st, &i, &inv, None).contains(Tag::SmrCliff) {
                first = Some(t);
            }
        }
        assert_eq!(first, Some(79));
    }

    /// 249 (AR-08): a cliff below 20 MB/s reset the write run, so a real SMR slowdown at 8 MB/s was never tagged; the
    /// run now continues through busy seconds that still write. Concurrent reads at 30 MB/s give no hit: they slow
    /// a hard disk's writes without any cache filling.
    #[test]
    fn smr_cliff_keeps_its_run_below_twenty_mb_s_and_needs_low_reads() {
        let inv = Inventory::reference_machine();
        let first = |reads: f64| {
            let mut st = TagState::new();
            let mut first = None;
            for t in 0..120 {
                let mut i = SecondInput::empty(Timestamp::from_secs(t));
                let (w, b, q, l, r) = if t < 60 {
                    (180e6, 0.98, 1.5, 20.0, 0.0)
                } else {
                    (8e6, 1.0, 8.0, 350.0, reads)
                };
                i.disks.push(DiskSignals {
                    disk: 1,
                    write_bytes_per_s: Some(w),
                    read_bytes_per_s: Some(r),
                    busy: Some(b),
                    queue: Some(q),
                    write_latency_ms: Some(l),
                    ..DiskSignals::default()
                });
                if first.is_none() && run(&mut st, &i, &inv, None).contains(Tag::SmrCliff) {
                    first = Some(t);
                }
            }
            first
        };
        assert_eq!(first(0.0), Some(79));
        assert_eq!(first(30e6), None);
    }

    /// Item 402 (TC-A3): the five tags that Advice items read (GAME.disk, X.nvme, BUILD.vmcap, D7, X.network,
    /// VR.airlink) and that no test produced, each at its threshold and below it or outside its gate. The VM cap is
    /// injected, so the case holds whatever default cap applies when none is read.
    #[test]
    fn the_tags_advice_items_read_hold_at_their_threshold_and_only_inside_their_gate() {
        use crate::score::FrameView;
        use crate::signals::NetSignals;
        use crate::workload::{WorkloadDecision, WorkloadRule};
        let inv = Inventory::reference_machine();
        // The reference machine's disk 0 is an NVMe drive, disk 1 a hard disk, and interface 0 its Wi-Fi.
        let input = |disk: Option<DiskSignals>, net: Option<NetSignals>, vm_working_set| {
            let mut i = SecondInput::empty(Timestamp::from_secs(1));
            i.disks.extend(disk);
            i.nets.extend(net);
            i.mem.vm_cap_bytes = Some(20_000_000_000);
            i.mem.vm_working_set_bytes = vm_working_set;
            i
        };
        let vm = |bytes: u64| vec![input(None, None, Some(bytes)); 60];
        let hdd = DiskSignals {
            disk: 1,
            read_latency_ms: Some(50.0),
            ..DiskSignals::default()
        };
        let hdd = input(Some(hdd), None, None);
        let nvme = |events: u64| {
            let d = DiskSignals {
                disk: 0,
                nvme_thermal_events: Some(events),
                ..DiskSignals::default()
            };
            input(Some(d), None, None)
        };
        let wifi = |rssi_dbm: Option<f64>, tx_bytes_per_s: Option<f64>| {
            let n = NetSignals {
                interface: 0,
                rssi_dbm,
                tx_bytes_per_s,
                ..NetSignals::default()
            };
            input(None, Some(n), None)
        };
        let frames = |p99: f64| FrameView {
            f: 10.0,
            c: None,
            g: None,
            gpu_busy: None,
            cpu_wait: None,
            p99: Some(p99),
            fps: None,
            sync_interval: None,
            dropped: None,
        };
        let vr = WorkloadDecision {
            workload: Workload::Vr,
            rule: WorkloadRule::Other,
            members: Vec::new(),
        };
        // The gates: none; frames of 10 ms with a p99 of 25 ms (stutter) and of 15 ms; NET ON on the Wi-Fi; VR.
        let gates: [(Option<FrameView>, Option<&WorkloadDecision>, &[usize]); 5] = [
            (None, None, &[]),
            (Some(frames(25.0)), None, &[]),
            (Some(frames(15.0)), None, &[]),
            (None, None, &[0]),
            (None, Some(&vr), &[]),
        ];
        let tx = wifi(None, Some(AIR_LINK_BPS / 8.0));
        // The tag, the seconds, the gate, and the seconds in which the tag holds.
        let rows: [(Tag, Vec<SecondInput>, usize, Vec<usize>); 12] = [
            (Tag::VmAtCap, vm(19_000_000_000), 0, vec![59]),
            (Tag::VmAtCap, vm(18_800_000_000), 0, vec![]),
            (Tag::StutterDisk, vec![hdd.clone()], 1, vec![0]),
            (Tag::StutterDisk, vec![hdd], 2, vec![]),
            (Tag::NvmeThermal, vec![nvme(3), nvme(4)], 0, vec![1]),
            (Tag::NvmeThermal, vec![nvme(3), nvme(3)], 0, vec![]),
            (Tag::WifiDegraded, vec![wifi(Some(-68.0), None)], 3, vec![0]),
            (Tag::WifiDegraded, vec![wifi(Some(-67.0), None)], 3, vec![]),
            (Tag::WifiDegraded, vec![wifi(Some(-66.0), None)], 3, vec![]),
            (Tag::WifiDegraded, vec![wifi(Some(-68.0), None)], 0, vec![]),
            (Tag::AirLink, vec![tx.clone()], 4, vec![0]),
            (Tag::AirLink, vec![tx], 0, vec![]),
        ];
        for (n, (tag, seconds, gate, expected)) in rows.into_iter().enumerate() {
            let (frames, workload, net_on) = gates[gate];
            let ctx = ScoreContext {
                inv: &inv,
                wan_bps: None,
                workload,
                frames,
                frames_applicable: false,
                vram: &[],
                render_gpu: inv.dgpu(),
                model_gpu: inv.dgpu(),
            };
            let capped = CappedTest::default();
            let mut st = TagState::new();
            let held: Vec<usize> = (0..seconds.len())
                .filter(|s| {
                    let ti = TagInputs {
                        input: &seconds[*s],
                        ctx: &ctx,
                        top: None,
                        cpu_all_smoothed: None,
                        capped: &capped,
                        vram: &[],
                        gpu_on: &[],
                        net_on,
                    };
                    st.evaluate(&ti).0.contains(tag)
                })
                .collect();
            assert_eq!(held, expected, "row {n}: {}", tag.name());
        }
    }

    /// Item 411 (G-05, G-12): the cooling and link tags of a card. `gpu_fan_stopped` needs the card at its temperature
    /// limit with a fan reading of 0 (rpm, else the intended duty): a card idling in its zero-rpm mode is not one;
    /// `gpu_hot_gap` needs the hotspot at its limit and 30 °C above the edge temperature; `pcie_slow` needs the card
    /// busy (GPU ON), since cards lower the link while they idle, and plausible link readings below their maxima.
    #[test]
    fn the_cooling_and_link_tags_need_their_whole_condition() {
        let inv = Inventory::reference_machine();
        let dgpu = inv.dgpu().expect("a discrete GPU");
        let card = |f: &dyn Fn(&mut crate::signals::GpuSignals)| {
            let mut g = crate::signals::GpuSignals {
                adapter: dgpu,
                util: Some(0.97),
                hotspot_c: Some(108.0),
                hotspot_limit_c: Some(110.0),
                edge_c: Some(70.0),
                fan_rpm: Some(1500.0),
                pcie_gen: Some(4.0),
                pcie_width: Some(16.0),
                pcie_gen_max: Some(4.0),
                pcie_width_max: Some(16.0),
                ..crate::signals::GpuSignals::default()
            };
            f(&mut g);
            g
        };
        let tags = |g: crate::signals::GpuSignals, busy: bool| {
            let mut input = SecondInput::empty(Timestamp::from_secs(1));
            input.gpus.push(g);
            let ctx = ScoreContext {
                inv: &inv,
                wan_bps: None,
                workload: None,
                frames: None,
                frames_applicable: false,
                vram: &[],
                render_gpu: inv.dgpu(),
                model_gpu: inv.dgpu(),
            };
            let capped = CappedTest::default();
            let on = [dgpu];
            let ti = TagInputs {
                input: &input,
                ctx: &ctx,
                top: None,
                cpu_all_smoothed: None,
                capped: &capped,
                vram: &[],
                gpu_on: if busy { &on } else { &[] },
                net_on: &[],
            };
            TagState::new().evaluate(&ti).0
        };
        // At the limit, the fan turning, the hotspot 38 °C above the edge, the link at its maximum.
        let t = tags(card(&|_| {}), true);
        assert!(
            t.contains(Tag::Thermal) && t.contains(Tag::GpuHotGap),
            "{t}"
        );
        assert!(
            !t.contains(Tag::GpuFanStopped) && !t.contains(Tag::PcieSlow),
            "{t}"
        );
        // A stopped fan at the limit; by NVML's intended duty without an rpm reading; not while the card is cool.
        assert!(tags(card(&|g| g.fan_rpm = Some(0.0)), true).contains(Tag::GpuFanStopped));
        let duty = card(&|g| {
            g.fan_rpm = None;
            g.fan_duty = Some(0.0);
        });
        assert!(tags(duty, true).contains(Tag::GpuFanStopped));
        let cool = card(&|g| {
            g.fan_rpm = Some(0.0);
            g.hotspot_c = Some(55.0);
        });
        assert!(
            !tags(cool, true).contains(Tag::GpuFanStopped),
            "zero-rpm mode"
        );
        for bad in [Some(f64::NAN), None] {
            let g = card(&|g| g.fan_rpm = bad);
            assert!(!tags(g, true).contains(Tag::GpuFanStopped), "{bad:?}");
        }
        // The gap: 23 °C is below the bound; no edge reading, or the limit from the driver's status alone, is none.
        assert!(!tags(card(&|g| g.edge_c = Some(85.0)), true).contains(Tag::GpuHotGap));
        assert!(!tags(card(&|g| g.edge_c = Some(f64::NAN)), true).contains(Tag::GpuHotGap));
        let status_only = card(&|g| {
            g.hotspot_c = None;
            g.thermal_throttle = Some(true);
        });
        let t = tags(status_only, true);
        assert!(
            t.contains(Tag::Thermal) && !t.contains(Tag::GpuHotGap),
            "{t}"
        );
        assert!(
            tags(card(&|g| g.hw_thermal_slowdown = Some(true)), true).contains(Tag::GpuHwThermal)
        );
        // The link: below its maximum generation or width only while busy; garbage readings are none.
        assert!(tags(card(&|g| g.pcie_gen = Some(3.0)), true).contains(Tag::PcieSlow));
        assert!(tags(card(&|g| g.pcie_width = Some(8.0)), true).contains(Tag::PcieSlow));
        assert!(
            !tags(card(&|g| g.pcie_gen = Some(1.0)), false).contains(Tag::PcieSlow),
            "idle"
        );
        for bad in [Some(f64::NAN), Some(9.0), Some(0.0), Some(5.0), None] {
            let g = card(&|g| g.pcie_gen = bad);
            assert!(!tags(g, true).contains(Tag::PcieSlow), "{bad:?}");
        }
        assert!(!tags(card(&|g| g.pcie_width_max = Some(64.0)), true).contains(Tag::PcieSlow));
    }

    /// [`run`] with `top` as the busiest thread and `net_on` the interfaces NET is ON on.
    fn run_with(
        input: &SecondInput,
        inv: &Inventory,
        top: Option<&TopThread>,
        wan_bps: Option<f64>,
        net_on: &[usize],
    ) -> Tags {
        let ctx = ScoreContext {
            inv,
            wan_bps,
            workload: None,
            frames: None,
            frames_applicable: false,
            vram: &[],
            render_gpu: inv.dgpu(),
            model_gpu: inv.dgpu(),
        };
        let capped = CappedTest::default();
        let ti = TagInputs {
            input,
            ctx: &ctx,
            top,
            cpu_all_smoothed: None,
            capped: &capped,
            vram: &[],
            gpu_on: &[],
            net_on,
        };
        TagState::new().evaluate(&ti).0
    }

    fn saturated(k: u32, w: f64) -> TopThread {
        TopThread {
            process: crate::signals::ProcessKey::default(),
            image: "app.exe".into(),
            tid: 1,
            t: 1.0,
            k,
            w,
        }
    }

    /// `thread_pool` needs more than two saturated threads; `bg_spinner` a saturated thread of a background process
    /// (weight below 1), also in an IDLE second.
    #[test]
    fn the_thread_tags_hold_on_their_bounds() {
        let inv = Inventory::reference_machine();
        let i = SecondInput::empty(Timestamp::from_secs(1));
        let pool =
            |k| run_with(&i, &inv, Some(&saturated(k, 1.0)), None, &[]).contains(Tag::ThreadPool);
        assert!(!pool(2));
        assert!(pool(3));
        let spinner = |w| {
            TagState::new()
                .evaluate_idle(&i, Some(&saturated(1, w)))
                .contains(Tag::BgSpinner)
        };
        assert!(spinner(0.5));
        assert!(!spinner(1.0), "a foreground thread");
    }

    /// `parked_ccd`: fewer processors unparked than the inventory has, the parked ones below 5 % busy and at least 2
    /// ready threads per unparked processor, inside a CPU_ALL episode.
    #[test]
    fn parked_ccd_needs_idle_parked_processors_and_a_queue_inside_the_gate() {
        let inv = Inventory::reference_machine();
        let parked = |unparked: u32, parked_busy: f64, ready: f64, gate: f64| {
            let mut i = SecondInput::empty(Timestamp::from_secs(1));
            i.cpu.unparked = Some(unparked);
            i.cpu.parked_max_busy = Some(parked_busy);
            i.cpu.ready_threads = Some(ready);
            run(&mut TagState::new(), &i, &inv, Some(gate)).contains(Tag::ParkedCcd)
        };
        assert!(parked(16, 0.01, 40.0, 1.0));
        assert!(!parked(32, 0.01, 80.0, 1.0), "every processor unparked");
        assert!(!parked(16, 0.05, 40.0, 1.0), "parked processors 5 % busy");
        assert!(!parked(16, 0.5, 40.0, 1.0), "parked processors busy");
        assert!(!parked(16, 0.01, 40.0, 0.5), "outside a CPU_ALL episode");
    }

    /// `standby_depleted` below 2 % of RAM; `vm_at_cap` against half the RAM when the VM's cap is not read.
    #[test]
    fn the_memory_tags_hold_on_their_bounds() {
        let inv = Inventory::reference_machine();
        let standby = |s: f64| {
            let mut i = SecondInput::empty(Timestamp::from_secs(1));
            i.mem.standby = Some(s);
            run(&mut TagState::new(), &i, &inv, None).contains(Tag::StandbyDepleted)
        };
        assert!(standby(0.01));
        assert!(!standby(0.02));
        let half = inv.ram_bytes / 2;
        let at_cap = |working_set: u64| {
            let mut st = TagState::new();
            let mut i = SecondInput::empty(Timestamp::from_secs(1));
            i.mem.vm_working_set_bytes = Some(working_set);
            (0..VM_CAP_SECONDS)
                .filter(|_| run(&mut st, &i, &inv, None).contains(Tag::VmAtCap))
                .count()
        };
        assert_eq!(
            at_cap(half / 100 * 96),
            1,
            "the 60th second at 96 % of half the RAM"
        );
        assert_eq!(at_cap(half / 2), 0);
    }

    /// `wan_bound`: the faster direction, in bits, within 10 % of a known, non-zero WAN rate while NET is ON.
    #[test]
    fn wan_bound_needs_the_throughput_near_a_known_wan_rate_while_net_is_on() {
        let inv = Inventory::reference_machine();
        let mut i = SecondInput::empty(Timestamp::from_secs(1));
        // 80 Mbit/s received on the Ethernet interface.
        i.nets.push(crate::signals::NetSignals {
            interface: 1,
            rx_bytes_per_s: Some(10e6),
            tx_bytes_per_s: Some(1e6),
            ..crate::signals::NetSignals::default()
        });
        let bound = |wan: f64, on: &[usize]| {
            run_with(&i, &inv, None, Some(wan), on).contains(Tag::WanBound)
        };
        assert!(bound(85e6, &[1]));
        assert!(!bound(100e6, &[1]));
        assert!(!bound(0.0, &[1]));
        assert!(!bound(85e6, &[]), "NET not ON");
    }

    /// cpu-support.md §6.3: a limit is inferred only for the unnamed power bit; with PL1 and PL2 one limit (within
    /// 3 %), power near it is PL1; a PL2 read as 0 W is no limit.
    #[test]
    fn inferred_power_limits_need_the_unnamed_bit_and_a_real_limit() {
        let inv = Inventory::reference_machine();
        let on = [false, false, true, true];
        assert_eq!(
            seen(&inv, &msr_second(0, 125.0), Some(1.0), Tag::Pl1Limit),
            [false; 4],
            "no throttling reported"
        );
        let with_pl2 = |pl2: f64, pkg: f64| {
            let mut i = msr_second(throttle::POWER, pkg);
            if let Some(m) = i.cpu.msr.as_mut() {
                m.pl2_w = Some(pl2);
            }
            i
        };
        assert_eq!(
            seen(&inv, &with_pl2(128.0, 122.0), Some(1.0), Tag::Pl1Limit),
            on
        );
        assert_eq!(
            seen(&inv, &with_pl2(0.0, 100.0), Some(1.0), Tag::Pl2Limit),
            [false; 4]
        );
    }

    /// A limit read as 0 is no limit: no PPT or TDC tag from it, and no measured PPT cap for the power tag.
    #[test]
    fn a_limit_of_zero_is_no_limit() {
        let inv = Inventory::reference_machine();
        let mut i = sdk_input(199.5, 88.0);
        if let Some(s) = i.cpu.sdk.as_mut() {
            s.ppt_limit_w = Some(0.0);
            s.tdc_limit_a = Some(0.0);
        }
        let tags = run(&mut TagState::new(), &i, &inv, Some(1.0));
        assert!(
            !tags.contains(Tag::PptLimit) && !tags.contains(Tag::TdcLimit),
            "{tags}"
        );
        // Without the SDK's PPT value the PPT limit is the measured cap of the power tag.
        if let Some(s) = i.cpu.sdk.as_mut() {
            s.ppt_w = None;
        }
        i.cpu.package_power_w = Some(50.0);
        let tags = run(&mut TagState::new(), &i, &inv, Some(1.0));
        assert!(!tags.contains(Tag::ProbablePowerLimit), "{tags}");
    }

    /// The plateau holds with package power varying by 1 % (cv .008 ≤ .03); a package exactly 5 °C below its limit
    /// is not cool.
    #[test]
    fn the_plateau_takes_steady_power_and_needs_more_than_5_c_of_headroom() {
        let inv = Inventory::reference_machine();
        let low = |t: i64| if t < 10 { 5500.0 } else { 4840.0 };
        let wobbling = plateau_seconds(&inv, 120, |t| {
            plateau_second(t, if t % 2 == 0 { 238.0 } else { 242.0 }, low(t))
        });
        assert_eq!(wobbling.first(), Some(&29), "{wobbling:?}");
        let at_margin = plateau_seconds(&inv, 120, |t| {
            let mut i = plateau_second(t, 240.0, low(t));
            i.cpu.sdk = Some(SdkSignals {
                tctl_c: Some(90.0),
                ..SdkSignals::default()
            });
            i
        });
        assert!(
            at_margin.is_empty(),
            "Tctl 90 °C, TjMax 95 °C: {at_margin:?}"
        );
    }

    /// N3C-F06: while any of the broker's Intel readings comes in (the throttle bits, PL1 or PL2), on one package or
    /// several, the plateau rule stays out: the broker's own tags speak.
    #[test]
    fn the_brokers_readings_alone_keep_the_plateau_rule_out() {
        let mut inv = Inventory::reference_machine();
        inv.cpu.vendor = Some(crate::advice::cpus::CpuVendor::Intel);
        let low = |t: i64| if t < 10 { 5500.0 } else { 4840.0 };
        // Each reading alone: the throttle bits, PL1 or PL2.
        let readings = [
            (Some(0), None, None),
            (None, Some(125.0), None),
            (None, None, Some(253.0)),
        ];
        for (throttle, pl1_w, pl2_w) in readings {
            let single = plateau_seconds(&inv, 120, |t| {
                let mut i = plateau_second(t, 240.0, low(t));
                i.cpu.msr = Some(crate::signals::MsrSignals {
                    throttle,
                    pl1_w,
                    pl2_w,
                    ..crate::signals::MsrSignals::default()
                });
                i
            });
            assert!(
                single.is_empty(),
                "{throttle:?} {pl1_w:?} {pl2_w:?}: {single:?}"
            );
            let several = plateau_seconds(&inv, 120, |t| {
                let mut i = plateau_second(t, 240.0, low(t));
                i.cpu.packages = (0..2u16)
                    .map(|package| PackageSignals {
                        package,
                        throttle,
                        pl1_w,
                        pl2_w,
                        ..PackageSignals::default()
                    })
                    .collect();
                i
            });
            assert!(
                several.is_empty(),
                "{throttle:?} {pl1_w:?} {pl2_w:?}: {several:?}"
            );
        }
    }

    /// N3C-F06: the broker's readings count for 5 s after the last one; from the 5th second without them the
    /// plateau rule decides again.
    #[test]
    fn the_brokers_readings_count_for_5_seconds_after_the_last_one() {
        let mut inv = Inventory::reference_machine();
        inv.cpu.vendor = Some(crate::advice::cpus::CpuVendor::Intel);
        let got = plateau_seconds(&inv, 90, |t| {
            let mut i = plateau_second(t, 240.0, if t < 10 { 5500.0 } else { 4840.0 });
            if t < 60 {
                i.cpu.msr = Some(crate::signals::MsrSignals {
                    pl1_w: Some(125.0),
                    ..crate::signals::MsrSignals::default()
                });
            }
            i
        });
        assert_eq!(got.first(), Some(&64), "{got:?}");
    }

    /// #193: with several processors the throttle bits of the packages add up (a bit both report stays), each
    /// package's inferred limit counts, and a package PPT limit of 0 W is no limit.
    #[test]
    fn the_packages_of_a_multi_processor_machine_add_their_limits() {
        let inv = Inventory::reference_machine();
        let packages = |f: &dyn Fn(u16, &mut PackageSignals)| {
            let mut i = SecondInput::empty(Timestamp::from_secs(1));
            i.cpu.packages = (0..2u16)
                .map(|package| {
                    let mut p = PackageSignals {
                        package,
                        ..PackageSignals::default()
                    };
                    f(package, &mut p);
                    p
                })
                .collect();
            i
        };
        let on = [false, false, true, true];
        let both_hot = packages(&|_, p| p.throttle = Some(throttle::THERMAL));
        assert_eq!(seen(&inv, &both_hot, Some(1.0), Tag::ThermalLimit), on);
        let at_pl1 = |p: &mut PackageSignals| {
            p.throttle = Some(throttle::POWER);
            p.power_w = Some(125.0);
            p.pl1_w = Some(125.0);
            p.pl2_w = Some(253.0);
        };
        let one = packages(&|n, p| {
            if n == 0 {
                at_pl1(p);
            } else {
                p.throttle = Some(0);
            }
        });
        assert_eq!(
            seen(&inv, &one, Some(1.0), Tag::Pl1Limit),
            on,
            "one package"
        );
        let both = packages(&|_, p| at_pl1(p));
        assert_eq!(seen(&inv, &both, Some(1.0), Tag::Pl1Limit), on, "both");
        let zero_ppt = packages(&|_, p| {
            p.power_w = Some(100.0);
            p.ppt_limit_w = Some(0.0);
        });
        assert_eq!(
            seen(&inv, &zero_ppt, Some(1.0), Tag::ProbablePowerLimit),
            [false; 4]
        );
    }

    /// An odd number of readings in the first 10 s: the middle one.
    #[test]
    fn the_episode_clock_of_an_odd_number_of_readings_is_the_middle_one() {
        let mut c = EpisodeClock::default();
        for f in [
            Some(5000.0),
            Some(5600.0),
            Some(5200.0),
            Some(5400.0),
            None,
            Some(5300.0),
            Some(5100.0),
            Some(5500.0),
            Some(5250.0),
            Some(5350.0),
            Some(1000.0),
        ] {
            c.observe(true, f);
        }
        assert_eq!(c.reference_mhz(), Some(5300.0));
    }

    /// A gap ends what a replay knew of a run: the next run is seen from its start and computes its own reference,
    /// unless the gap came before any evaluated second. A second outside a run keeps no reference.
    #[test]
    fn after_a_gap_only_a_replay_without_earlier_seconds_takes_the_stored_reference() {
        let inv = Inventory::reference_machine();
        let stored = |t: i64| {
            let mut i = plateau_second(t, 170.0, 4800.0);
            i.cpu.stored_reference_mhz = Some(Some(5400.0));
            i
        };
        let deficit_after_gap = |before: i64| {
            let mut st = TagState::new();
            for t in 0..before {
                run(&mut st, &plateau_second(t, 170.0, 4800.0), &inv, Some(0.5));
            }
            st.reset();
            run(&mut st, &stored(before), &inv, Some(1.0)).contains(Tag::ClockDeficit)
        };
        assert!(deficit_after_gap(0));
        assert!(!deficit_after_gap(2));
        let mut st = TagState::new();
        run(&mut st, &stored(0), &inv, Some(1.0));
        assert_eq!(st.reference_mhz(), Some(5400.0));
        run(&mut st, &stored(1), &inv, Some(0.5));
        assert_eq!(st.reference_mhz(), None, "outside the run");
    }

    fn hdd_write(w: f64, busy: f64, queue: f64, latency_ms: f64) -> DiskSignals {
        DiskSignals {
            disk: 1,
            write_bytes_per_s: Some(w),
            busy: Some(busy),
            queue: Some(queue),
            write_latency_ms: Some(latency_ms),
            ..DiskSignals::default()
        }
    }

    /// The first second (from 0) at which `smr_cliff` holds on the hard disk over `seconds`.
    fn first_cliff(seconds: impl Iterator<Item = DiskSignals>) -> Option<i64> {
        let inv = Inventory::reference_machine();
        let mut st = TagState::new();
        (0i64..).zip(seconds).find_map(|(t, d)| {
            let mut i = SecondInput::empty(Timestamp::from_secs(t));
            i.disks.push(d);
            run(&mut st, &i, &inv, None)
                .contains(Tag::SmrCliff)
                .then_some(t)
        })
    }

    /// A hit needs a write latency of 100 ms or a queue of 4, either one, and reads below 5 MB/s.
    #[test]
    fn an_smr_hit_needs_a_slow_write_or_a_deep_queue_and_few_reads() {
        let cliff = |queue: f64, latency_ms: f64, reads: f64| {
            first_cliff((0..120).map(|t| {
                if t < 60 {
                    hdd_write(180e6, 0.98, 1.5, 20.0)
                } else {
                    DiskSignals {
                        read_bytes_per_s: Some(reads),
                        ..hdd_write(25e6, 1.0, queue, latency_ms)
                    }
                }
            }))
        };
        assert_eq!(cliff(1.5, 350.0, 0.0), Some(79));
        assert_eq!(cliff(8.0, 20.0, 0.0), Some(79));
        assert_eq!(cliff(1.5, 20.0, 0.0), None);
        assert_eq!(cliff(8.0, 350.0, 5e6), None, "reads at 5 MB/s");
    }

    /// AR-08: only a fast second (≥ 20 MB/s) starts a write run, a busy second writing ≥ 1 MB/s keeps it, any other
    /// second ends it; B0 is the 90th percentile of the run's first 60 fast seconds, and a hit counts for the last 30
    /// seconds.
    #[test]
    fn the_smr_write_run_its_baseline_and_its_window() {
        let fast = hdd_write(180e6, 0.98, 1.5, 20.0);
        let slow = hdd_write(8e6, 1.0, 8.0, 350.0);
        let calm = hdd_write(8e6, 1.0, 1.5, 20.0);
        let quiet = hdd_write(5e6, 0.3, 0.5, 5.0);
        let pause = first_cliff((0..150).map(|t| match t {
            0..60 => fast,
            60 => quiet,
            _ => slow,
        }));
        assert_eq!(pause, None, "a second that is not busy ends the run");
        let late_start = first_cliff((0..60).map(|t| match t {
            0..5 | 10.. => slow,
            _ => fast,
        }));
        assert_eq!(
            late_start,
            Some(34),
            "the run counts from its first fast second"
        );
        let short_start = first_cliff((0..60).map(|t| if t < 2 { fast } else { slow }));
        assert_eq!(short_start, Some(29), "slow seconds stay out of B0");
        // 54 seconds at 100 MB/s and 6 at 200 MB/s: B0 100 MB/s, so 45 MB/s is no drop; the 61st fast second at
        // 200 MB/s is not in B0.
        let bursts = first_cliff((0..150).map(|t| match t {
            0..54 => hdd_write(100e6, 0.98, 1.5, 20.0),
            54..61 => hdd_write(200e6, 0.98, 1.5, 20.0),
            _ => hdd_write(45e6, 1.0, 8.0, 350.0),
        }));
        assert_eq!(bursts, None);
        // One hit, 10 seconds without, then 19 hits: 20 of the last 30 seconds.
        let window = first_cliff((0..120).map(|t| match t {
            0..60 => fast,
            60 | 71.. => slow,
            _ => calm,
        }));
        assert_eq!(window, Some(89));
    }
}
