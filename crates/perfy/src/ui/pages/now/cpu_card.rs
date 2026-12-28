//! The CPU card of Now (UIR-10; ui-review-2026-10-06.md §3.1 and §4.1; UIR-D1 A, UIR-D3), from the topology and
//! aggregates of [`crate::ui::cpu_view`]:
//!
//! - the package block (UIR-22 order): Load (the headline) and Utility (secondary, with its hover text), the
//!   highest effective clock; PPT, TDC and EDC as `value / limit` and Tctl with its headroom to
//!   the HTC limit ("73.8 °C of 95.0 °C (21.2 °C headroom)"), each with a headroom bar and the share; the busiest
//!   thread and the core voltage (the SoC voltage is under "Other values");
//! - the CCD table, one row per CCD: `CCD | Load | Max (15 min) | Busiest CPU | Eff. clock mean / max | Temp |
//!   Cores power | Parked` (the Load's 15-minute maximum, UIR-26; its minimum and mean in the Load's hover text;
//!   clocks below 1 GHz in MHz, LC-14);
//! - the heat strip of the logical processors ([`heat_strip::now`]) with its scale;
//! - collapsed: the per-core table (`Core | CCD | CPU a | CPU b | Eff. clock | Min | Max | Power`, clocks
//!   in MHz), and the scheduler counters followed by the CPU values no other part shows.
//!
//! On a machine with several processors (DEC-190) the headline Load is the whole machine's (the mean of every
//! logical processor), followed by one line per processor ("Processor 1", "Processor 2"); the limit and temperature
//! rows are each processor's, marked "(P1)"; group and core names carry the processor's mark ("All cores (P2)",
//! "Core 24 (P2)"); the scheduler table has a column per processor. One processor reads as before.
//!
//! Load is `cpu.busy` at every level. "Busiest CPU" is the busiest logical processor (hardware); "Busiest thread" is
//! `cpu.thread.max_busy` (a software thread). There is no sparkline (UIR-D5); the hover text of a package value ends
//! with its 15-minute statistics (UIR-26). Every value is a named
//! AccessKit node: a value backed by one series is named by its entity and label ("CPU CCD 0: Temperature"), as in
//! the other cards; a value the UI computes is named the same way ("CPU CCD 0: Busiest CPU").

use super::cards;
use crate::ui::cpu_view::{self, CpuEntity, CpuRole, Logical, Topology, processor_label};
use crate::ui::format::{FormatProfile, with_unit};
use crate::ui::model::{Domain, Freshness, Model, RingStats, SeriesInfo};
use crate::ui::sources;
use crate::ui::widgets::{self, heat_strip};
use eframe::egui::{self, RichText};
use perfy_model::identity::SeriesId;
use perfy_model::units::Unit;
use std::collections::{BTreeMap, BTreeSet};

const DASH: &str = "\u{2013}";

/// Spacing of the card's grids: rows as tall as a line of text.
const ROW_SPACING: [f32; 2] = [12.0, 2.0];

/// The heading of the collapsed scheduler table.
pub const SCHEDULER: &str = "Scheduler and counters";

/// The sub-heading, under the scheduler table, of the CPU values that no other part of the card shows.
pub const OTHER_VALUES: &str = "Other values";

/// The caption of the heat strip's scale.
pub const STRIP_CAPTION: &str = "per logical processor; hatched: parked";

/// The scheduler and counter metrics of the collapsed table, with their labels, in the plan's order (UIR-10).
pub const SCHEDULER_METRICS: [(&str, &str); 7] = [
    ("cpu.privileged", "Privileged time"),
    ("cpu.dpc", "DPC time"),
    ("cpu.interrupt", "Interrupt time"),
    ("cpu.performance", "Performance"),
    ("cpu.queue.ready", "Ready threads"),
    ("cpu.context_switches", "Context switches"),
    ("cpu.system_calls", "System calls"),
];

/// The hover text of "Busiest thread".
pub const BUSIEST_THREAD_TOOLTIP: &str = "The busiest software thread, as a share of one logical processor. \
                                          Busiest CPU in the CCD table is the busiest logical processor.";

/// The label of the package power from the energy meter (EMI), under "Other values" (LUI-18): PPT, from the
/// SDK, is the package power of the always-visible part.
pub const PACKAGE_POWER: &str = "Package power (energy meter)";

/// The hover text of [`PACKAGE_POWER`].
pub const PACKAGE_POWER_TOOLTIP: &str = "The package energy the CPU's energy meter (EMI) counted over the last \
                                         interval, as power. PPT is the SMU's own package power, which it \
                                         holds against the PPT limit; the two are measured differently and do \
                                         not match exactly.";

/// The hover text of "Busiest CPU".
pub const MAX_CPU_TOOLTIP: &str = "The busiest logical processor of the CCD now (a \"CPU n\" of Task Manager); its number is in the value's hover text.";

/// The heading of the CCD table's 15-minute maximum of the Load, on two lines (LC-14: "Max" named no window and
/// read like "Max CPU" beside it).
pub const CCD_MAX: &str = "Max\n15 min";

/// The heading of the CCD table's busiest logical processor, on two lines ([`cpu_view::MAX_CPU`]).
pub const CCD_BUSIEST: &str = "Busiest\nCPU";

/// A column heading of one or more lines (`\n`), each right-aligned in a cell of `width` points, one under the other
/// (CPU-UI-1); the responses of the lines.
fn head_lines(ui: &mut egui::Ui, heading: &str, width: f32) -> Vec<egui::Response> {
    if !heading.contains('\n') {
        return vec![widgets::live::head(ui, heading, width)];
    }
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        heading
            .split('\n')
            .map(|line| widgets::live::head(ui, line, width))
            .collect()
    })
    .inner
}

/// The CPU-domain series of the model with their places, and the topology of their keys.
pub struct CpuSeries<'a> {
    model: &'a Model,
    pub topology: Topology,
    /// Each series with its CPU entity (`None` on other entities such as `sys`), in catalogue order.
    series: Vec<(Option<CpuEntity>, &'a SeriesInfo)>,
    /// The first package: the lowest with a package series, else the lowest of the topology, else 0.
    pub package: u16,
    /// Every package of the package series and the topology, ascending (DEC-190).
    pub packages: Vec<u16>,
    /// Whether the value cells keep room for the age of a value that is not current ([`CpuSeries::room`]): in the
    /// card's wide form only.
    age_room: bool,
}

/// The Load of one processor (package): its own `cpu.busy`, else the mean of its logical processors.
#[derive(Debug, Clone, PartialEq)]
pub struct PackageLoad {
    pub package: u16,
    pub load: Option<f64>,
    /// The package's `cpu.utility`.
    pub utility: Option<f64>,
    /// The series the load comes from.
    pub ids: Vec<SeriesId>,
    /// The package's logical processors in the topology (the weight of its load in the machine's).
    pub lps: usize,
}

/// The whole machine's Load on several processors (DEC-190): the mean of every logical processor, as the mean of
/// the processors' loads weighted by their logical processors (equal weights when the topology does not give them).
#[derive(Debug, Clone, PartialEq)]
pub struct MachineLoad {
    pub load: Option<f64>,
    pub utility: Option<f64>,
    /// The series of every processor's load.
    pub ids: Vec<SeriesId>,
    /// The processors without a load value: the machine's load leaves them out and is drawn weak.
    pub missing: Vec<u16>,
    pub packages: Vec<PackageLoad>,
}

use cpu_view::weighted_mean;

impl<'a> CpuSeries<'a> {
    pub fn of(model: &'a Model) -> CpuSeries<'a> {
        let series: Vec<(Option<CpuEntity>, &SeriesInfo)> = model
            .series
            .values()
            .filter(|s| s.domain == Domain::Cpu)
            .map(|s| (cpu_view::parse_entity(s.desc.key.entity.as_str()), s))
            .collect();
        let topology = Topology::from_keys(series.iter().map(|(_, s)| s.desc.key.entity.as_str()))
            .with_facts(model.cpu_facts(), model.vcache_ccd());
        let with_series: BTreeSet<u16> = series
            .iter()
            .filter_map(|(e, _)| match e {
                Some(CpuEntity::Package { package }) => Some(*package),
                _ => None,
            })
            .collect();
        let mut packages = with_series.clone();
        packages.extend(topology.packages());
        let package = with_series
            .first()
            .or_else(|| packages.first())
            .copied()
            .unwrap_or(0);
        CpuSeries {
            model,
            topology,
            series,
            package,
            packages: packages.into_iter().collect(),
            age_room: true,
        }
    }

    /// The room the age of the values of `ids` takes in their cells while one is stale ([`cards::age_room`], UIR-07,
    /// BC-3074); none in the card's compact form, where a value with its age is cut with an ellipsis as before (its
    /// full text in its node and hover text, BC-600), so that the compact form fits the narrowest column (BC-305).
    fn room(&self, ui: &egui::Ui, profile: &FormatProfile, ids: &[SeriesId]) -> f32 {
        if self.age_room {
            cards::age_room(ui, self.model, profile, ids)
        } else {
            0.0
        }
    }

    /// Whether the machine has several processors (DEC-190).
    pub fn several(&self) -> bool {
        self.packages.len() > 1 || self.topology.several_packages()
    }

    /// `label` with the mark of `package`'s processor, "PPT (P2)", on a machine with several processors.
    fn marked(&self, package: u16, label: &str) -> String {
        if self.several() {
            format!("{label} ({})", cpu_view::processor_mark(package))
        } else {
            label.to_owned()
        }
    }

    /// The packages whose limit and temperature rows the package block shows: every one on several processors.
    fn row_packages(&self) -> Vec<u16> {
        if self.several() {
            self.packages.clone()
        } else {
            vec![self.package]
        }
    }

    /// The Load of `package`: its own `cpu.busy`, else the mean of its logical processors.
    pub fn package_load(&self, package: u16) -> PackageLoad {
        let at = Some(CpuEntity::Package { package });
        let lps: Vec<Logical> = self
            .topology
            .logical()
            .filter(|l| l.package == package)
            .collect();
        let (load, ids) = match self.value("cpu.busy", at) {
            Some((v, id)) => (Some(v), vec![id]),
            None => {
                let values: Vec<(f64, SeriesId)> = lps
                    .iter()
                    .filter_map(|l| {
                        self.value(
                            "cpu.busy",
                            Some(CpuEntity::Logical {
                                package,
                                ccd: l.ccd,
                                core: l.core,
                                lp: l.lp,
                            }),
                        )
                    })
                    .collect();
                (
                    cpu_view::mean(values.iter().map(|x| x.0)),
                    values.iter().map(|x| x.1).collect(),
                )
            }
        };
        PackageLoad {
            package,
            load: load.filter(|v| v.is_finite()),
            utility: self
                .value("cpu.utility", at)
                .map(|x| x.0)
                .filter(|v| v.is_finite()),
            ids,
            lps: lps.len(),
        }
    }

    /// The whole machine's Load (DEC-190).
    pub fn machine_load(&self) -> MachineLoad {
        let packages: Vec<PackageLoad> = self
            .packages
            .iter()
            .map(|p| self.package_load(*p))
            .collect();
        let of = |pick: fn(&PackageLoad) -> Option<f64>| {
            let values: Vec<(f64, usize)> = packages
                .iter()
                .filter_map(|p| pick(p).map(|v| (v, p.lps)))
                .collect();
            weighted_mean(&values)
        };
        MachineLoad {
            load: of(|p| p.load),
            utility: of(|p| p.utility),
            ids: packages.iter().flat_map(|p| p.ids.clone()).collect(),
            missing: packages
                .iter()
                .filter(|p| p.load.is_none())
                .map(|p| p.package)
                .collect(),
            packages,
        }
    }

    /// The series of `metric` at `at` (`None`: on a non-CPU entity such as `sys`), in catalogue order.
    fn all<'s>(
        &'s self,
        metric: &'s str,
        at: Option<CpuEntity>,
    ) -> impl Iterator<Item = &'a SeriesInfo> + 's {
        self.series
            .iter()
            .filter(move |(e, s)| *e == at && s.metric() == metric)
            .map(|(_, s)| *s)
    }

    /// The first series of `metric` at `at`.
    fn first(&self, metric: &str, at: Option<CpuEntity>) -> Option<&'a SeriesInfo> {
        self.all(metric, at).next()
    }

    /// The latest value of `metric` at `at`, and its series.
    fn value(&self, metric: &str, at: Option<CpuEntity>) -> Option<(f64, SeriesId)> {
        self.all(metric, at)
            .find_map(|s| self.model.last_value(s.id).map(|v| (v, s.id)))
    }

    fn pkg(&self) -> Option<CpuEntity> {
        Some(CpuEntity::Package {
            package: self.package,
        })
    }

    /// The CCDs of the topology and of the CCD-level series, in (package, CCD) order.
    pub fn ccds(&self) -> Vec<(u16, u16)> {
        let mut set: BTreeSet<(u16, u16)> = self
            .topology
            .ccds
            .iter()
            .map(|c| (c.package, c.ccd))
            .collect();
        for (e, _) in &self.series {
            if let Some(CpuEntity::Ccd { package, ccd }) = e {
                set.insert((*package, *ccd));
            }
        }
        set.into_iter().collect()
    }

    /// The row of the CCD table of CCD `ccd` of `package`.
    pub fn ccd_row(&self, package: u16, ccd: u16) -> CcdRow {
        let at = Some(CpuEntity::Ccd { package, ccd });
        let topo = self
            .topology
            .ccds
            .iter()
            .find(|c| (c.package, c.ccd) == (package, ccd));
        let cores: Vec<u16> =
            topo.map_or_else(Vec::new, |c| c.cores.iter().map(|k| k.core).collect());
        let lps: Vec<(u16, u16)> = topo.map_or_else(Vec::new, |c| {
            c.cores
                .iter()
                .flat_map(|k| k.lps.iter().map(move |&lp| (k.core, lp)))
                .collect()
        });
        let lp_values = |metric: &str| -> Vec<(u16, f64, SeriesId)> {
            lps.iter()
                .filter_map(|&(core, lp)| {
                    let at = Some(CpuEntity::Logical {
                        package,
                        ccd,
                        core,
                        lp,
                    });
                    self.value(metric, at).map(|(v, id)| (lp, v, id))
                })
                .collect()
        };
        let core_values = |metric: &str| -> Vec<(f64, SeriesId)> {
            cores
                .iter()
                .filter_map(|&core| {
                    self.value(metric, Some(CpuEntity::Core { package, ccd, core }))
                })
                .collect()
        };
        let ids = |v: &[(f64, SeriesId)]| v.iter().map(|x| x.1).collect::<Vec<_>>();
        let loads = lp_values("cpu.busy");
        let lp_loads = || loads.iter().map(|(lp, v, _)| (*lp, *v));
        let load_ids: Vec<SeriesId> = loads.iter().map(|x| x.2).collect();
        let parked = lp_values("cpu.parked");
        let clocks = core_values("cpu.freq.effective");
        let powers = core_values("cpu.power.core");
        let own = self.value("cpu.busy", at);
        let (load, load_from) = match own {
            Some((v, id)) => (Some(v), vec![id]),
            None => (cpu_view::mean(lp_loads().map(|(_, v)| v)), load_ids.clone()),
        };
        // AMD: the CCD's own sensor; Intel has no group sensor, so the group shows its hottest core.
        let temp = self.value("cpu.temp.ccd", at).or_else(|| {
            cores
                .iter()
                .filter_map(|&core| {
                    self.value(
                        "cpu.temp.core",
                        Some(CpuEntity::Core { package, ccd, core }),
                    )
                })
                .max_by(|a, b| a.0.total_cmp(&b.0))
        });
        let max_cpu = cpu_view::busiest(lp_loads());
        let (cores_power, power_from) = match cpu_view::sum(powers.iter().map(|x| x.0)) {
            Some(w) => (Some(w), ids(&powers)),
            None => match self.value("cpu.power.cores", at) {
                Some((w, id)) => (Some(w), vec![id]),
                None => (None, Vec::new()),
            },
        };
        CcdRow {
            package,
            ccd,
            load,
            utility: self.value("cpu.utility", at).map(|(v, _)| v),
            max_cpu,
            clock: cpu_view::mean_max(clocks.iter().map(|x| x.0)),
            temp: temp.map(|(v, _)| v),
            cores_power,
            parked: cpu_view::parked(parked.iter().map(|x| x.1)),
            inputs: CcdInputs {
                load: load_from,
                busiest: max_cpu
                    .and_then(|(lp, _)| loads.iter().find(|(l, _, _)| *l == lp).map(|x| x.2)),
                max_cpu: load_ids,
                clock: ids(&clocks),
                temp: temp.map(|x| x.1).into_iter().collect(),
                cores_power: power_from,
                parked: parked.iter().map(|x| x.2).collect(),
            },
        }
    }

    /// Whether the card shows `info` outside the "Other values" list. On several processors every processor's
    /// load, limits, temperatures and scheduler counters have their place; the core voltage is the first's only.
    fn has_place(&self, entity: Option<CpuEntity>, info: &SeriesInfo) -> bool {
        let metric = info.metric();
        match entity {
            Some(CpuEntity::Package { package })
                if package == self.package
                    || (self.several() && self.packages.contains(&package)) =>
            {
                matches!(
                    metric,
                    "cpu.busy"
                        | "cpu.utility"
                        | "cpu.tctl"
                        | "cpu.htc.limit"
                        | "cpu.ppt"
                        | "cpu.ppt.limit"
                        | "cpu.tdc"
                        | "cpu.tdc.limit"
                        | "cpu.edc"
                        | "cpu.edc.limit"
                        | "cpu.privileged"
                        | "cpu.dpc"
                        | "cpu.interrupt"
                        | "cpu.performance"
                ) || (metric == "cpu.voltage.core" && package == self.package)
                    || (matches!(metric, "cpu.temp.package" | "cpu.temp.limit")
                        && self.shows_package_temperature(package))
            }
            Some(CpuEntity::Package { .. }) => false,
            Some(CpuEntity::Ccd { .. }) => matches!(
                metric,
                "cpu.busy"
                    | "cpu.utility"
                    | "cpu.temp.ccd"
                    | "cpu.power.cores"
                    | "cpu.privileged"
                    | "cpu.dpc"
                    | "cpu.interrupt"
                    | "cpu.performance"
            ),
            Some(CpuEntity::Core { .. }) => {
                matches!(metric, "cpu.freq.effective" | "cpu.power.core")
            }
            Some(CpuEntity::Logical { .. }) => matches!(metric, "cpu.busy" | "cpu.parked"),
            None => {
                metric == "cpu.thread.max_busy"
                    || SCHEDULER_METRICS.iter().any(|(m, _)| *m == metric)
            }
        }
    }

    /// Whether the package block shows the package temperature and its limit of `package` (an Intel CPU, which
    /// has no Tctl).
    fn shows_package_temperature(&self, package: u16) -> bool {
        let at = Some(CpuEntity::Package { package });
        self.first("cpu.tctl", at).is_none() && self.first("cpu.temp.package", at).is_some()
    }

    /// The series no other part of the card shows (package clock, non-core power, energies, ...); not those the
    /// service collects nothing for now (BC-2000: a dash without a cause is not a value).
    pub fn more(&self) -> Vec<&'a SeriesInfo> {
        self.series
            .iter()
            .filter(|(e, s)| !self.has_place(*e, s) && !self.model.not_collected(s))
            .map(|(_, s)| *s)
            .collect()
    }
}

/// One row of the CCD table.
#[derive(Debug, Clone, PartialEq)]
pub struct CcdRow {
    pub package: u16,
    pub ccd: u16,
    /// Load (ratio): the CCD's `cpu.busy`, else the mean of its logical processors.
    pub load: Option<f64>,
    /// Utility (ratio), shown in the hover text of the load.
    pub utility: Option<f64>,
    /// "Busiest CPU": the busiest logical processor and its load.
    pub max_cpu: Option<(u16, f64)>,
    /// Effective clock mean and maximum over the CCD's cores (Hz).
    pub clock: Option<(f64, f64)>,
    pub temp: Option<f64>,
    /// The sum of the cores' power, else the CCD's `cpu.power.cores` (W).
    pub cores_power: Option<f64>,
    /// Parked logical processors and the number of parked flags.
    pub parked: (usize, usize),
    /// The series each value comes from (for its age).
    pub inputs: CcdInputs,
}

/// The series each value of a CCD row comes from.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CcdInputs {
    pub load: Vec<SeriesId>,
    pub max_cpu: Vec<SeriesId>,
    /// The series of the busiest logical processor, which Busiest CPU is read from (item 346).
    pub busiest: Option<SeriesId>,
    pub clock: Vec<SeriesId>,
    pub temp: Vec<SeriesId>,
    pub cores_power: Vec<SeriesId>,
    pub parked: Vec<SeriesId>,
}

/// `5.48 / 5.55 GHz`; the pair in MHz when a clock is below 1 GHz, as the package row and Settings say (LC-14):
/// `200 / 1 160 MHz`, `70 / 230 MHz`.
pub fn clock_text(profile: &FormatProfile, mean_max: (f64, f64)) -> String {
    let (mean, max) = mean_max;
    // One unit for the pair, so that the column keeps its width: MHz as soon as one clock is below 1 GHz.
    if mean.min(max) < 1e9 {
        format!(
            "{} / {}",
            profile.number(mean / 1e6, 0),
            with_unit(&profile.number(max / 1e6, 0), "MHz")
        )
    } else {
        format!(
            "{} / {}",
            profile.number(mean / 1e9, 2),
            with_unit(&profile.number(max / 1e9, 2), "GHz")
        )
    }
}

/// `0/16`, or a dash without parked flags.
pub fn parked_text(parked: (usize, usize)) -> String {
    if parked.1 == 0 {
        DASH.to_owned()
    } else {
        format!("{}/{}", parked.0, parked.1)
    }
}

/// `73.8 °C of 95.0 °C (21.2 °C headroom)` in its three shown parts: the value, the limit and the headroom; "(at
/// the limit)" for a difference that rounds to 0.0 °C (LV-10, BC-2854: it read "(0.0 °C over)"), "over" only from
/// 0.05 °C above it.
pub fn tctl_parts(profile: &FormatProfile, tctl: f64, limit: f64) -> (String, String, String) {
    let q = |v: f64| profile.quantity(Unit::Celsius, "cpu.tctl", v);
    let room = limit - tctl;
    let headroom = if room.abs() < AT_LIMIT_C {
        "(at the limit)".to_owned()
    } else if room > 0.0 {
        format!("({} headroom)", q(room))
    } else {
        format!("({} over)", q(-room))
    };
    (q(tctl), q(limit), headroom)
}

/// A difference to the HTC limit smaller than this reads "at the limit": it rounds to 0.0 °C at one decimal.
const AT_LIMIT_C: f64 = 0.05;

/// `73.8 °C of 95.0 °C (21.2 °C headroom)`: Tctl against the HTC limit, in one text (UIR-22).
pub fn tctl_text(profile: &FormatProfile, tctl: f64, limit: f64) -> String {
    let (t, l, room) = tctl_parts(profile, tctl, limit);
    format!("{t} of {l} {room}")
}

/// The hover text of a heat-strip cell: "CPU 11 (CCD 0 core 5, SMT 1): 87 %, effective clock 5.08 GHz, not parked";
/// parts without data are left out. The position reads by the topology's facts ([`Topology::position`]): the V-Cache
/// die is marked ("CCD 0 (V-Cache) core 5"), an Intel cell reads "CPU 20 (E-core 12, cluster 2)".
pub fn cell_hover(
    profile: &FormatProfile,
    topology: &Topology,
    l: &Logical,
    load: Option<f64>,
    clock: Option<f64>,
    parked: Option<bool>,
) -> String {
    let mut text = format!("{}: ", topology.position(l).cell_name(l.lp));
    match load {
        Some(v) => text.push_str(&with_unit(&profile.number(v * 100.0, 0), "%")),
        None => text.push_str("no data"),
    }
    if let Some(hz) = clock {
        text.push_str(", effective clock ");
        text.push_str(&super::strip::ghz(profile, hz));
    }
    match parked {
        Some(true) => text.push_str(", parked"),
        Some(false) => text.push_str(", not parked"),
        None => {}
    }
    text
}

/// The body of the CPU card.
pub(super) fn show(ui: &mut egui::Ui, model: &Model, profile: &FormatProfile) {
    let mut cpu = CpuSeries::of(model);
    let ccds = cpu.ccds();
    // BC-305: in a narrow column the package block takes one value per row and the CCD table drops its 15-minute
    // maximum, cores power and parked columns (in the CCD's hover text), measured as the GPU and storage tables.
    let wide = widgets::WideForm::new(("perfy-now-wide-form", "cpu", "always-visible"));
    let compact = !wide.fits(ui);
    // Item 369: the room for ages only in the wide form, which falls back to the compact one when it does not fit.
    cpu.age_room = !compact;
    let offered = ui.available_width();
    // The always-visible part in rows as tall as its text, so that the card stays within 320 points (UIR-10).
    let taken = ui
        .scope(|ui| {
            ui.spacing_mut().interact_size.y = LINE;
            ui.spacing_mut().item_spacing.y = ROW_SPACING[1];
            package_block(ui, &cpu, profile, compact);
            cards::absences(ui, model, Domain::Cpu);
            if !ccds.is_empty() {
                ui.add_space(6.0);
                ccd_table(ui, &cpu, profile, &ccds, compact);
            }
        })
        .response
        .rect
        .width();
    if !compact {
        wide.measured(ui, offered, taken);
    }
    if cpu.topology.logical_count() > 0 {
        ui.add_space(6.0);
        strip(ui, &cpu, profile);
        ui.add_space(4.0);
        per_core(ui, &cpu, profile);
    }
    scheduler(ui, &cpu, profile, &ccds);
}

/// Height of a line of body text: the row height of the card's always-visible part.
const LINE: f32 = 15.0;

/// A value of the card: its text (with its age when an input is stale) and whether it is drawn weak (UIR-07; also
/// when an input is estimated, R19-F02).
fn current(
    model: &Model,
    profile: &FormatProfile,
    ids: &[SeriesId],
    text: String,
) -> (String, bool) {
    demoted(model, ids, cards::aged(model, profile, ids, text))
}

/// [`current`] for the maximum of the series `ids` read from `own` ([`cards::max_reading`]): weak for an estimated
/// input only when `own` is (item 346, [`cards::aged_max`]).
fn current_max(
    model: &Model,
    profile: &FormatProfile,
    ids: &[SeriesId],
    own: SeriesId,
    text: String,
) -> (String, bool) {
    demoted(model, ids, cards::aged_max(model, profile, ids, own, text))
}

/// `aged`, a value of the series `ids` with its age, as the card shows it: the words of an input flagged
/// IMPLAUSIBLE instead (DEC-125, item 433: "implausible reading", weak), and weak while the collector is not connected.
fn demoted(model: &Model, ids: &[SeriesId], aged: (String, bool)) -> (String, bool) {
    if let Some(tagged) = ids
        .iter()
        .filter_map(|id| model.series.get(id))
        .find_map(|info| cards::implausible_text(model, info))
    {
        return (tagged, true);
    }
    let (text, weak) = aged;
    (text, weak || !model.is_connected())
}

/// The hover text of a value without one of its own when an input is estimated (R19-F02): why it is drawn weak, in
/// the words of the first estimated input's source (`model::estimated_text`).
fn estimated_hover(model: &Model, ids: &[SeriesId]) -> Option<&'static str> {
    ids.iter().find_map(|id| match model.freshness(*id) {
        Some(Freshness::Estimated { processors }) => {
            Some(crate::ui::model::estimated_text(processors))
        }
        _ => None,
    })
}

/// Draws a value named `name`, weak when demoted, with an optional hover text, in a live-value cell of `width`
/// points (BC-600): right-aligned, so that the table keeps its shape as the text changes.
fn value_cell(
    ui: &mut egui::Ui,
    name: &str,
    shown: (String, bool),
    strong: bool,
    hover: Option<&str>,
    width: f32,
) {
    let (text, demoted) = shown;
    widgets::live::cell(ui, width, |ui| {
        let response = if demoted {
            cards::weak_value(ui, name, &text)
        } else {
            widgets::named_value(ui, name, &text, strong)
        };
        if let Some(h) = hover {
            response.on_hover_text(h);
        }
    });
}

/// The live-value width of the series `info`: the widest ordinary text of its unit, and room for its age while it
/// is not current (UIR-07, BC-3074).
fn width_of(ui: &egui::Ui, cpu: &CpuSeries, profile: &FormatProfile, info: &SeriesInfo) -> f32 {
    widgets::live::unit_width(ui, profile, info.desc.unit, info.metric())
        + cpu.room(ui, profile, &[info.id])
}

/// A minimum or maximum cell of the 15-minute columns (BC-600): a named value in a live-value cell of `width`.
fn range_cell(ui: &mut egui::Ui, name: &str, text: &str, width: f32) {
    widgets::live::cell(ui, width, |ui| {
        widgets::named_value(ui, name, text, false);
    });
}

/// The series' freshness, its source and the source's status, as the other cards' hover texts say it: "fresh; source
/// rmsdk Ok" (UIR-21), then its 15-minute statistics on a second line (UIR-26).
fn source_hover(model: &Model, profile: &FormatProfile, info: &SeriesInfo) -> String {
    let mut state = cards::source_text(model, info);
    if let Some(line) = cards::implausible_hover(model, profile, info) {
        state = format!(
            "{state}
{line}"
        );
    }
    match cards::ring_text(model, profile, info) {
        Some(ring) => format!("{state}\n{ring}"),
        None => state,
    }
}

/// The 15-minute statistics of a value computed from several series of one group: of the series itself when
/// there is one, else of the tick-by-tick mean of their rings (a CCD's Load from its logical processors).
pub fn mean_ring_stats(model: &Model, ids: &[SeriesId]) -> Option<RingStats> {
    if let [id] = ids {
        return model.ring_stats(*id);
    }
    let mut by_tick: BTreeMap<i64, (f64, usize)> = BTreeMap::new();
    for id in ids {
        for (t, v) in model.live.get(id).into_iter().flat_map(|l| l.ring.iter()) {
            let e = by_tick.entry(*t).or_default();
            e.0 += v;
            e.1 += 1;
        }
    }
    RingStats::of(by_tick.values().map(|(sum, n)| sum / *n as f64))
}

/// One item of the package block: a label, the value's accessible name, its shown text and hover text.
struct Item {
    label: String,
    name: String,
    shown: (String, bool),
    strong: bool,
    hover: String,
    /// The width of the value's live cell.
    width: f32,
}

/// The item of the series of `metric` at `at`, labelled `label` (or the series' own label).
fn series_item(
    ui: &egui::Ui,
    cpu: &CpuSeries,
    profile: &FormatProfile,
    metric: &str,
    at: Option<CpuEntity>,
    label: Option<&str>,
) -> Option<Item> {
    let info = cpu.first(metric, at)?;
    let model = cpu.model;
    let text = model.last_value(info.id).map_or_else(
        || DASH.to_owned(),
        |v| profile.quantity(info.desc.unit, metric, v),
    );
    let label = label.unwrap_or(&info.metric_label).to_owned();
    Some(Item {
        name: format!("{}: {label}", info.entity_label),
        label,
        shown: current(model, profile, &[info.id], text),
        strong: false,
        hover: source_hover(model, profile, info),
        width: width_of(ui, cpu, profile, info),
    })
}

/// The highest effective clock of the package's cores (of every processor's on several, DEC-190), as an item: drawn
/// weak for an estimated core only when the maximum is that core's reading, the estimated cores named in the hover
/// text (item 346).
fn clock_item(ui: &egui::Ui, cpu: &CpuSeries, profile: &FormatProfile) -> Option<Item> {
    let model = cpu.model;
    let several = cpu.several();
    let cores: Vec<(SeriesId, f64, String)> = cpu
        .series
        .iter()
        .filter_map(|(e, s)| match e {
            Some(CpuEntity::Core { package, ccd, core })
                if (several || *package == cpu.package) && s.metric() == "cpu.freq.effective" =>
            {
                let name = cpu.topology.core_name(*package, *ccd, *core);
                model.last_value(s.id).map(|v| (s.id, v, name))
            }
            _ => None,
        })
        .filter(|(_, v, _)| !v.is_nan())
        .collect();
    let values: Vec<(SeriesId, f64)> = cores.iter().map(|(id, v, _)| (*id, *v)).collect();
    let (own, hz) = cards::max_reading(model, &values)?;
    let ids: Vec<SeriesId> = values.iter().map(|(id, _)| *id).collect();
    let mut hover = if several {
        "The highest effective clock among the cores of every processor.".to_owned()
    } else {
        "The highest effective clock among the cores.".to_owned()
    };
    let core_name = |id: SeriesId| {
        cores
            .iter()
            .find(|(c, _, _)| *c == id)
            .map_or_else(String::new, |(_, _, name)| name.clone())
    };
    if let Some(line) = cards::max_hover(model, &ids, own, core_name) {
        hover = format!("{hover}\n{line}");
    }
    Some(Item {
        label: "Effective clock".to_owned(),
        name: if several {
            "CPU: Max effective clock".to_owned()
        } else {
            format!("CPU package {}: Max effective clock", cpu.package)
        },
        shown: current_max(
            model,
            profile,
            &ids,
            own,
            format!("{} max", super::strip::ghz(profile, hz)),
        ),
        strong: false,
        hover,
        width: widgets::live::texts_width(
            ui,
            [format!("{} max", super::strip::ghz(profile, 9.99e9))],
        ) + cpu.room(ui, profile, &ids),
    })
}

/// The package block (UIR-22 order): Load and Utility, the highest effective clock and package power; PPT, TDC,
/// EDC and Tctl each on a row with its limit, a headroom bar and the share; then the busiest thread and the core
/// voltage. The SoC voltage is under "Other values" (the always-visible part stays within 320 points).
fn package_block(ui: &mut egui::Ui, cpu: &CpuSeries, profile: &FormatProfile, compact: bool) {
    let pkg = cpu.pkg();
    let several = cpu.several();
    let machine = several.then(|| cpu.machine_load());
    let (mut load, mut utility) = match &machine {
        Some(m) => machine_items(ui, cpu, profile, m),
        None => (
            series_item(ui, cpu, profile, "cpu.busy", pkg, Some("Load")),
            series_item(ui, cpu, profile, "cpu.utility", pkg, Some("Utility")),
        ),
    };
    if let Some(i) = &mut load {
        i.strong = true;
        if !several {
            i.hover = format!(
                "% Processor Time, the mean of all logical processors; {}",
                i.hover
            );
        }
    }
    // LUI-49: no "(i)" marker; like every label of the card, it gives its explanation on hover.
    if let Some(i) = &mut utility {
        i.hover = cpu_view::UTILITY_TOOLTIP.to_owned();
    }
    // DEC-190: under the machine's Load, one line per processor.
    let processors: Vec<Item> = machine
        .iter()
        .flat_map(|m| &m.packages)
        .map(|p| processor_item(ui, cpu, profile, p))
        .collect();
    let busy = cpu_view::BUSIEST_THREAD;
    let mut busiest = series_item(ui, cpu, profile, "cpu.thread.max_busy", None, Some(busy));
    if let Some(i) = &mut busiest {
        i.hover = BUSIEST_THREAD_TOOLTIP.to_owned();
    }
    // LUI-18: the energy meter's package power is under "Other values"; PPT is the package power shown here.
    let top: Vec<Item> = [load, utility].into_iter().flatten().collect();
    let clock: Vec<Item> = clock_item(ui, cpu, profile).into_iter().collect();
    let voltage = cpu
        .first("cpu.voltage.core", pkg)
        .map(|i| cpu.marked(cpu.package, &i.metric_label));
    let bottom: Vec<Item> = [
        busiest,
        series_item(
            ui,
            cpu,
            profile,
            "cpu.voltage.core",
            pkg,
            voltage.as_deref(),
        ),
    ]
    .into_iter()
    .flatten()
    .collect();
    let per_row = if compact { 1 } else { 2 };
    // BC-600: the values of the first value column (Load, the processors, clock, busiest thread, voltage) end at one
    // edge.
    let first_column = top
        .iter()
        .chain(&processors)
        .chain(&clock)
        .chain(&bottom)
        .map(|i| i.width)
        .fold(0.0, f32::max);
    let pairs = |ui: &mut egui::Ui, items: &[Item]| {
        for pair in items.chunks(per_row) {
            for (place, item) in pair.iter().enumerate() {
                ui.label(&item.label).on_hover_text(&item.hover);
                let width = if place == 0 { first_column } else { item.width };
                value_cell(
                    ui,
                    &item.name,
                    item.shown.clone(),
                    item.strong,
                    Some(&item.hover),
                    width,
                );
            }
            ui.end_row();
        }
    };
    egui::Grid::new("now-cpu-package")
        .num_columns(4)
        .spacing(ROW_SPACING)
        .show(ui, |ui| {
            pairs(ui, &top);
            // One processor per row, right under the machine's Load.
            for item in &processors {
                pairs(ui, std::slice::from_ref(item));
            }
            pairs(ui, &clock);
            for package in cpu.row_packages() {
                for (value, limit) in [
                    ("cpu.ppt", "cpu.ppt.limit"),
                    ("cpu.tdc", "cpu.tdc.limit"),
                    ("cpu.edc", "cpu.edc.limit"),
                ] {
                    if limit_row(ui, cpu, profile, package, (value, limit), compact) {
                        ui.end_row();
                    }
                }
                tctl_rows(ui, cpu, profile, package, compact);
                package_temperature_row(ui, cpu, profile, package, compact);
            }
            pairs(ui, &bottom);
        });
}

/// The 15-minute statistics of a value computed from `ids`, as the hover line "Since 14:02: min …, max …, mean …".
fn ring_line(model: &Model, profile: &FormatProfile, ids: &[SeriesId]) -> Option<String> {
    let ratio = |v: f64| profile.quantity(Unit::Ratio, "cpu.busy", v);
    mean_ring_stats(model, ids).map(|s| {
        format!(
            "{}: min {}, max {}, mean {}",
            cards::ring_span_start(model, profile),
            ratio(s.min),
            ratio(s.max),
            ratio(s.mean)
        )
    })
}

/// The machine's Load and Utility items on several processors (DEC-190), named "CPU: Load" and "CPU: Utility".
/// Without a processor's load the value leaves it out, is drawn weak and says so.
fn machine_items(
    ui: &egui::Ui,
    cpu: &CpuSeries,
    profile: &FormatProfile,
    m: &MachineLoad,
) -> (Option<Item>, Option<Item>) {
    let model = cpu.model;
    let ratio = |v: f64| profile.quantity(Unit::Ratio, "cpu.busy", v);
    let width = widgets::live::unit_width(ui, profile, Unit::Ratio, "cpu.busy");
    let mut shown = current(
        model,
        profile,
        &m.ids,
        m.load.map_or_else(|| DASH.to_owned(), ratio),
    );
    let mut hover = vec![format!(
        "% Processor Time, the mean of all logical processors of the {} processors",
        m.packages.len()
    )];
    if !m.missing.is_empty() {
        shown.1 = true;
        let names: Vec<String> = m.missing.iter().map(|p| processor_label(*p)).collect();
        hover.push(format!("No data from {}", names.join(", ")));
    }
    hover.extend(ring_line(model, profile, &m.ids));
    let load = Item {
        label: "Load".to_owned(),
        name: "CPU: Load".to_owned(),
        shown,
        strong: true,
        hover: hover.join("\n"),
        width: width + cpu.room(ui, profile, &m.ids),
    };
    let utility = m.utility.map(|u| Item {
        label: "Utility".to_owned(),
        name: "CPU: Utility".to_owned(),
        shown: current(model, profile, &[], ratio(u)),
        strong: false,
        hover: String::new(),
        width,
    });
    (Some(load), utility)
}

/// The line of one processor under the machine's Load (DEC-190): "Processor 1 | 50.0 %", named "Processor 1: Load".
fn processor_item(
    ui: &egui::Ui,
    cpu: &CpuSeries,
    profile: &FormatProfile,
    p: &PackageLoad,
) -> Item {
    let model = cpu.model;
    let ratio = |v: f64| profile.quantity(Unit::Ratio, "cpu.busy", v);
    let label = processor_label(p.package);
    let mut hover = vec![if p.lps > 0 {
        format!(
            "The Load of {}: the mean of its {} logical processors",
            label.to_lowercase(),
            p.lps
        )
    } else {
        format!("The Load of {}", label.to_lowercase())
    }];
    hover.extend(p.utility.map(|u| format!("Utility {}", ratio(u))));
    hover.extend(ring_line(model, profile, &p.ids));
    Item {
        name: format!("{label}: Load"),
        label,
        shown: current(
            model,
            profile,
            &p.ids,
            p.load.map_or_else(|| DASH.to_owned(), ratio),
        ),
        strong: false,
        hover: hover.join("\n"),
        width: widgets::live::unit_width(ui, profile, Unit::Ratio, "cpu.busy")
            + cpu.room(ui, profile, &p.ids),
    }
}

/// One row of a value with its limit (UIR-22): `PPT | 101.0 W / 200.0 W | bar | 51 %`; the value, the limit and the
/// share are nodes named by the value's caption, the limit's caption and `<caption>: share`. Without the limit the
/// row has the value only; without the value no row (returns false). The compact form has no bar.
fn limit_row(
    ui: &mut egui::Ui,
    cpu: &CpuSeries,
    profile: &FormatProfile,
    package: u16,
    (metric, limit_metric): (&str, &str),
    compact: bool,
) -> bool {
    let model = cpu.model;
    let at = Some(CpuEntity::Package { package });
    let Some(info) = cpu.first(metric, at) else {
        return false;
    };
    let limit = cpu.first(limit_metric, at);
    let hover = source_hover(model, profile, info);
    ui.label(cpu.marked(package, &info.metric_label))
        .on_hover_text(&hover);
    let value = model.last_value(info.id);
    let limit_value = limit.and_then(|l| model.last_value(l.id).map(|v| (l, v)));
    let caption = info.caption();
    ui.horizontal(|ui| {
        let text = value.map_or_else(
            || DASH.to_owned(),
            |v| profile.quantity(info.desc.unit, metric, v),
        );
        value_cell(
            ui,
            &caption,
            current(model, profile, &[info.id], text),
            false,
            Some(&hover),
            width_of(ui, cpu, profile, info),
        );
        if let Some((l, lv)) = limit_value {
            ui.label("/");
            let text = profile.quantity(l.desc.unit, l.metric(), lv);
            value_cell(
                ui,
                &l.caption(),
                current(model, profile, &[l.id], text),
                false,
                None,
                width_of(ui, cpu, profile, l),
            );
        }
    });
    headroom_cells(
        ui,
        profile,
        &caption,
        value.zip(limit_value.map(|(_, l)| l)),
        compact,
    );
    true
}

/// The bar and share cells of a limit row; two empty cells without a value and a limit. The compact form (BC-305)
/// keeps the share without its bar, as the narrow GPU and storage tables do: with the bar the package block ran
/// past a 640-point window.
fn headroom_cells(
    ui: &mut egui::Ui,
    profile: &FormatProfile,
    caption: &str,
    pair: Option<(f64, f64)>,
    compact: bool,
) {
    match pair.filter(|(_, l)| *l > 0.0) {
        Some((v, l)) => {
            if !compact {
                ui.vertical(|ui| {
                    ui.add_space((LINE - widgets::BAR_HEIGHT) / 2.0);
                    widgets::neutral_bar(ui, v / l, cards::BAR_WIDTH);
                });
            }
            let share = cards::share_text(profile, v, l).unwrap_or_else(|| DASH.to_owned());
            let width = cards::share_width(ui, profile);
            range_cell(ui, &cards::share_name(caption), &share, width);
        }
        None if compact => widgets::empty_cell(ui),
        None => {
            widgets::empty_cell(ui);
            widgets::empty_cell(ui);
        }
    }
}

/// The live-value width of the Tctl text: the widest of "99.9 °C of 95.0 °C (4.9 °C over)" and
/// "50.0 °C of 95.0 °C (45.0 °C headroom)".
fn tctl_width(ui: &egui::Ui, profile: &FormatProfile) -> f32 {
    widgets::live::texts_width(
        ui,
        [
            tctl_text(profile, 99.9, 95.0),
            tctl_text(profile, 50.0, 95.0),
        ],
    )
}

/// The Tctl row (UIR-21, UIR-22): one node "CPU package 0: Tctl" reading "73.8 °C of 95.0 °C (21.2 °C headroom)",
/// from the first fresh source of the preference table (the other in its hover text), then the bar and the share
/// of the HTC limit. A limit without a Tctl to pair with stays visible on its own.
fn tctl_rows(
    ui: &mut egui::Ui,
    cpu: &CpuSeries,
    profile: &FormatProfile,
    package: u16,
    compact: bool,
) {
    let model = cpu.model;
    let at = Some(CpuEntity::Package { package });
    let limit = cpu.first("cpu.htc.limit", at);
    let limit_value = limit.and_then(|l| model.last_value(l.id).map(|v| (l, v)));
    let tctls: Vec<&SeriesInfo> = cpu.all("cpu.tctl", at).collect();
    let resolved = sources::resolve(model, &tctls);
    let lines: Vec<(&SeriesInfo, String, String, Option<&sources::Resolved>)> =
        match resolved.first() {
            Some(r) => vec![(r.shown, r.name(), r.label(), Some(r))],
            None => tctls
                .iter()
                .map(|s| (*s, s.caption(), s.metric_label.clone(), None))
                .collect(),
        };
    for (info, caption, label, quantity) in &lines {
        let mut hover = source_hover(model, profile, info);
        if let Some(r) = quantity {
            hover = format!("{}\n{hover}", sources::hover_text(model, profile, r));
        }
        if let Some((limit, _)) = limit_value {
            hover = format!("{hover}\nLimit: {}", limit.caption());
        }
        // LC-16: a CCD at 69.4 °C under a Tctl of 64.5 °C looked wrong; it is how AMD reports them.
        hover = format!("{hover}\n{TCTL_NOTE}");
        ui.label(cpu.marked(package, label)).on_hover_text(&hover);
        let value = model.last_value(info.id);
        ui.horizontal(|ui| {
            let mut ids = vec![info.id];
            let text = match (value, limit_value) {
                (Some(t), Some((limit, l))) => {
                    ids.push(limit.id);
                    tctl_text(profile, t, l)
                }
                (Some(t), None) => profile.quantity(Unit::Celsius, "cpu.tctl", t),
                (None, _) => DASH.to_owned(),
            };
            let shown = current(model, profile, &ids, text);
            let width = if limit_value.is_some() {
                tctl_width(ui, profile) + cpu.room(ui, profile, &ids)
            } else {
                width_of(ui, cpu, profile, info)
            };
            value_cell(ui, caption, shown, false, Some(&hover), width);
        });
        headroom_cells(
            ui,
            profile,
            caption,
            value.zip(limit_value.map(|(_, l)| l)),
            compact,
        );
        ui.end_row();
    }
    if let (true, Some((limit, l))) = (tctls.is_empty(), limit_value) {
        ui.label(cpu.marked(package, &limit.metric_label));
        let text = profile.quantity(limit.desc.unit, limit.metric(), l);
        let shown = current(model, profile, &[limit.id], text);
        let hover = estimated_hover(model, &[limit.id]);
        let width = width_of(ui, cpu, profile, limit);
        value_cell(ui, &limit.caption(), shown, false, hover, width);
        ui.end_row();
    }
}

/// The package temperature row of a CPU without Tctl (Intel, cpu-support.md §5.3): "Package temperature | 62.0 °C of
/// 100.0 °C (38.0 °C headroom) | bar | share", the limit being TjMax; its hover text names it ("TjMax 100.0 °C").
fn package_temperature_row(
    ui: &mut egui::Ui,
    cpu: &CpuSeries,
    profile: &FormatProfile,
    package: u16,
    compact: bool,
) {
    if !cpu.shows_package_temperature(package) {
        return;
    }
    let at = Some(CpuEntity::Package { package });
    let Some(info) = cpu.first("cpu.temp.package", at) else {
        return;
    };
    let model = cpu.model;
    let limit = cpu.first("cpu.temp.limit", at);
    let limit_value = limit.and_then(|l| model.last_value(l.id).map(|v| (l, v)));
    let value = model.last_value(info.id);
    let mut hover = source_hover(model, profile, info);
    if let Some((_, l)) = limit_value {
        hover = format!(
            "{hover}\nTjMax {}",
            profile.quantity(Unit::Celsius, "cpu.temp.limit", l)
        );
    }
    ui.label(cpu.marked(package, &info.metric_label))
        .on_hover_text(&hover);
    let caption = info.caption();
    ui.horizontal(|ui| {
        let mut ids = vec![info.id];
        let text = match (value, limit_value) {
            (Some(t), Some((limit, l))) => {
                ids.push(limit.id);
                tctl_text(profile, t, l)
            }
            (Some(t), None) => profile.quantity(Unit::Celsius, "cpu.temp.package", t),
            (None, _) => DASH.to_owned(),
        };
        let shown = current(model, profile, &ids, text);
        let width = if limit_value.is_some() {
            tctl_width(ui, profile) + cpu.room(ui, profile, &ids)
        } else {
            width_of(ui, cpu, profile, info)
        };
        value_cell(ui, &caption, shown, false, Some(&hover), width);
    });
    headroom_cells(
        ui,
        profile,
        &caption,
        value.zip(limit_value.map(|(_, l)| l)),
        compact,
    );
    ui.end_row();
}

/// The hover line of Tctl (LC-16): why a CCD can read above it. Tctl is AMD's control value, not one sensor's
/// reading (cpu-support.md section 5.3).
pub const TCTL_NOTE: &str = "Tctl is the control value AMD's firmware holds against the temperature limit and the \
                             board uses to control cooling, not the reading of one sensor; the CCD temperatures read \
                             each die. A CCD can read a few degrees above Tctl: both are as the CPU reports them.";

/// The hover text of the CCD table's temperature on AMD (LC-16).
pub const CCD_TEMP_TOOLTIP: &str = "The CCD's own sensor. It can read a few degrees above Tctl, AMD's control value (see Tctl's hover text).";

/// The column headings of the CCD table, with their hover texts.
/// The 15-minute column is the maximum only: with a minimum column the table outgrows the card at 1 280 points; the
/// minimum and the mean are in the Load's hover text.
const CCD_COLUMNS: [(&str, Option<&str>); 8] = [
    ("CCD", None),
    ("Load", None),
    (
        CCD_MAX,
        Some(
            "The highest Load of the last 15 minutes; the hover text of the Load gives the minimum and mean",
        ),
    ),
    (CCD_BUSIEST, Some(MAX_CPU_TOOLTIP)),
    (
        "Eff. clock",
        Some("Effective clock: mean / maximum over the CCD's cores"),
    ),
    ("Temp", Some(CCD_TEMP_TOOLTIP)),
    ("Cores power", None),
    (
        "Parked",
        Some("Parked logical processors / logical processors"),
    ),
];

/// The live-value widths of the CCD table's columns (BC-600).
///
/// One width per column of [`CCD_COLUMNS`] (the CCD's name has none): the widest of the column's ordinary values and
/// of its heading, so that the heading and the values end at one edge (CPU-UI-1).
struct CcdWidths([f32; 8]);

/// The live-value width under the heading `column` of [`CCD_COLUMNS`]; `None` for the CCD's name.
fn ccd_column_width(column: usize, widths: &CcdWidths) -> Option<f32> {
    (column > 0).then(|| widths.0.get(column).copied().unwrap_or(0.0))
}

fn ccd_table(
    ui: &mut egui::Ui,
    cpu: &CpuSeries,
    profile: &FormatProfile,
    ccds: &[(u16, u16)],
    compact: bool,
) {
    // The columns a compact table leaves out: the 15-minute maximum, cores power and parked.
    let keep = |column: usize| !compact || ![2, 6, 7].contains(&column);
    let has_tctl = cpu.first("cpu.tctl", cpu.pkg()).is_some();
    let model = cpu.model;
    let ratio = |v: f64| profile.quantity(Unit::Ratio, "cpu.busy", v);
    let dash = |v: Option<String>| v.unwrap_or_else(|| DASH.to_owned());
    // BC-600: each column has a fixed width, from the widest ordinary text of its values.
    let live = |texts: &[String]| widgets::live::texts_width(ui, texts);
    let values = [
        0.0,
        live(&[ratio(0.999)]),
        live(&[ratio(0.999)]),
        live(&[ratio(0.999)]),
        live(&[
            clock_text(profile, (9.99e9, 9.99e9)),
            clock_text(profile, (999e6, 9.99e9)),
        ]),
        live(&[profile.quantity(Unit::Celsius, "cpu.temp.ccd", 99.9)]),
        live(&[profile.quantity(Unit::Watt, "cpu.power.cores", 99.9)]),
        live(&[parked_text((99, 99))]),
    ];
    // BC-3074: each value column keeps room for the age of a value of its rows that is not current (the 15-minute
    // maximum has none).
    let mut rooms = [0.0_f32; 8];
    for &(package, ccd) in ccds {
        let i = cpu.ccd_row(package, ccd).inputs;
        for (c, ids) in [
            (1, &i.load),
            (3, &i.max_cpu),
            (4, &i.clock),
            (5, &i.temp),
            (6, &i.cores_power),
            (7, &i.parked),
        ] {
            if let Some(r) = rooms.get_mut(c) {
                *r = r.max(cpu.room(ui, profile, ids));
            }
        }
    }
    let widths = CcdWidths(std::array::from_fn(|c| {
        let head = CCD_COLUMNS.get(c).map_or(0.0, |(h, _)| {
            live(&h.split('\n').map(str::to_owned).collect::<Vec<_>>())
        });
        let room = rooms.get(c).copied().unwrap_or(0.0);
        (values.get(c).copied().unwrap_or(0.0) + room).max(head)
    }));
    egui::Grid::new("now-cpu-ccds")
        .num_columns((0..CCD_COLUMNS.len()).filter(|c| keep(*c)).count())
        .striped(true)
        .spacing(ROW_SPACING)
        .show(ui, |ui| {
            for (column, (head, hover)) in CCD_COLUMNS.into_iter().enumerate() {
                if !keep(column) {
                    continue;
                }
                // The first column names the groups of this CPU: "CCD", or "Group" for core groups. LD-03: the
                // maximum's window as this window holds it ("Max" over "10 min" in a window just opened).
                let ring_head;
                let head = if column == 0 {
                    cpu.topology.group_heading()
                } else if head == CCD_MAX {
                    ring_head = format!("Max\n{}", cards::ring_span_heading(model));
                    ring_head.as_str()
                } else {
                    head
                };
                // The hover texts that say "CCD" say "core group" where the groups are not CCDs; the note on Tctl
                // only where there is a Tctl (AMD).
                let noun = cpu.topology.group_noun();
                let hover = hover
                    .filter(|_| column != 5 || has_tctl)
                    .map(|h| h.replace("the CCD", &format!("the {noun}")))
                    .map(|h| match model.ring_start() {
                        Some(t) => h.replace(
                            "of the last 15 minutes",
                            &format!("since {}", profile.time(t)),
                        ),
                        None => h,
                    });
                // CPU-UI-1: the headings of the value columns end at the edge of their values; LC-14: a heading of two
                // lines ("Max" over "15 min") names its window without widening the card.
                let responses = match ccd_column_width(column, &widths) {
                    Some(width) => head_lines(ui, head, width),
                    None => vec![ui.label(RichText::new(head).strong())],
                };
                if let Some(h) = hover {
                    for r in responses {
                        r.on_hover_text(&h);
                    }
                }
            }
            ui.end_row();
            for &(package, ccd) in ccds {
                let row = cpu.ccd_row(package, ccd);
                let entity = format!("CPU {}", cpu.topology.label(package, ccd));
                let now = |ids: &[SeriesId], text: String| current(model, profile, ids, text);
                let i = &row.inputs;
                let power = row
                    .cores_power
                    .map(|w| profile.quantity(Unit::Watt, "cpu.power.cores", w));
                // PG-08, BC-305: the compact table names a one-group V-Cache part without its L3 size ("All cores
                // (V-Cache)"), which its hover text gives; the full name ran the table past a 640-point window.
                let (full, short) = (
                    cpu.topology.label(package, ccd),
                    cpu.topology.short_label(package, ccd),
                );
                let label = ui
                    .horizontal(|ui| {
                        let size = egui::vec2(10.0, 10.0);
                        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                        let number = cpu.topology.colour_number(package, ccd);
                        let colour = cpu_view::role_colour(CpuRole::Ccd(number), ui.visuals());
                        ui.painter().rect_filled(rect, 2.0, colour);
                        ui.label(if compact { &short } else { &full });
                    })
                    .response;
                if compact {
                    let name = if short == full {
                        String::new()
                    } else {
                        format!("{full}. ")
                    };
                    label.on_hover_text(format!(
                        "{name}Cores power {}; parked {}",
                        dash(power.clone()),
                        parked_text(row.parked)
                    ));
                }
                // UIR-26: the Load's 15-minute maximum as a column, the minimum and mean in its hover text.
                let stats = mean_ring_stats(model, &i.load);
                let ring = stats.map(|s| {
                    format!(
                        "{}: min {}, max {}, mean {}",
                        cards::ring_span_start(model, profile),
                        ratio(s.min),
                        ratio(s.max),
                        ratio(s.mean)
                    )
                });
                let utility = row
                    .utility
                    .map(|u| format!("Utility {}. {}", ratio(u), cpu_view::UTILITY_TOOLTIP));
                let load_hover = [utility, ring].into_iter().flatten().collect::<Vec<_>>();
                let load_hover = (!load_hover.is_empty()).then(|| load_hover.join("\n"));
                let name = format!("{entity}: Load");
                let shown = now(&i.load, dash(row.load.map(ratio)));
                value_cell(ui, &name, shown, true, load_hover.as_deref(), widths.0[1]);
                if keep(2) {
                    let [_, max_name] = cards::ring_names(&name);
                    let text = dash(stats.map(|s| ratio(s.max)));
                    range_cell(ui, &max_name, &text, widths.0[2]);
                }
                let max_hover = row
                    .max_cpu
                    .and_then(|(lp, _)| cpu.topology.find(lp))
                    .map(|l| cpu.topology.tooltip(&l));
                let name = format!("{entity}: {}", cpu_view::MAX_CPU);
                let text = dash(row.max_cpu.map(|(_, v)| ratio(v)));
                let shown = match i.busiest {
                    Some(own) => current_max(model, profile, &i.max_cpu, own, text),
                    None => now(&i.max_cpu, text),
                };
                value_cell(ui, &name, shown, false, max_hover.as_deref(), widths.0[3]);
                let shown = now(&i.clock, dash(row.clock.map(|c| clock_text(profile, c))));
                value_cell(
                    ui,
                    &format!("{entity}: {CCD_CLOCK}"),
                    shown,
                    false,
                    estimated_hover(model, &i.clock),
                    widths.0[4],
                );
                let temp = row
                    .temp
                    .map(|t| profile.quantity(Unit::Celsius, "cpu.temp.ccd", t));
                value_cell(
                    ui,
                    &format!("{entity}: Temperature"),
                    now(&i.temp, dash(temp)),
                    false,
                    estimated_hover(model, &i.temp),
                    widths.0[5],
                );
                if keep(6) {
                    value_cell(
                        ui,
                        &format!("{entity}: Cores power"),
                        now(&i.cores_power, dash(power)),
                        false,
                        estimated_hover(model, &i.cores_power),
                        widths.0[6],
                    );
                }
                if keep(7) {
                    let parked = now(&i.parked, parked_text(row.parked));
                    let hover = estimated_hover(model, &i.parked);
                    let name = format!("{entity}: Parked");
                    value_cell(ui, &name, parked, false, hover, widths.0[7]);
                }
                ui.end_row();
            }
        });
}

/// Width the strip's scale needs beside the strip: "0 %", the 120-point bar and "100 % Load".
const CAPTION_WIDTH: f32 = 230.0;

/// The heat strip with its scale to the right, or under it when the card is too narrow.
fn strip(ui: &mut egui::Ui, cpu: &CpuSeries, profile: &FormatProfile) {
    let connected = cpu.model.is_connected();
    let lp_value = |metric: &str, l: &Logical| {
        let at = Some(CpuEntity::Logical {
            package: l.package,
            ccd: l.ccd,
            core: l.core,
            lp: l.lp,
        });
        cpu.value(metric, at).map(|(v, _)| v)
    };
    let cell_of = |l: &Logical| {
        let load = lp_value("cpu.busy", l);
        let parked = lp_value("cpu.parked", l).map(|v| v >= 0.5);
        let core = Some(CpuEntity::Core {
            package: l.package,
            ccd: l.ccd,
            core: l.core,
        });
        let clock = cpu.value("cpu.freq.effective", core).map(|(v, _)| v);
        let cell = match (parked, load) {
            (Some(true), _) => heat_strip::Cell::Parked,
            (_, Some(v)) => heat_strip::Cell::Load((v * 100.0) as f32),
            (_, None) => heat_strip::Cell::Missing,
        };
        let mut hover = cell_hover(profile, &cpu.topology, l, load, clock, parked);
        if !connected {
            hover.push_str(" (last value received)");
        }
        (cell, hover)
    };
    let scale = |ui: &mut egui::Ui| {
        ui.vertical(|ui| {
            heat_strip::caption(ui, "");
            ui.label(RichText::new(STRIP_CAPTION).weak());
        });
    };
    // The scale stands beside the strip only when the strip fits in one row of groups beside it (PG-08).
    let width = heat_strip::now_width(ui, &cpu.topology);
    if ui.available_width() >= width + 8.0 + CAPTION_WIDTH {
        ui.horizontal_top(|ui| {
            heat_strip::now(ui, &cpu.topology, profile, cell_of);
            ui.add_space(8.0);
            scale(ui);
        });
    } else {
        heat_strip::now(ui, &cpu.topology, profile, cell_of);
        scale(ui);
    }
}

/// The accessible name of a CCD row's clock cell after "<CCD>: " (item 623, A-15): it says what its two numbers
/// are, which only the column header's hover said, out of a screen reader's reach.
pub const CCD_CLOCK: &str = "Effective clock, mean / maximum";

/// The collapsed per-core table: `Core | CCD (or Group; not with one group) | CPU a | CPU b | Eff. clock | Min | Max | Power`.
fn per_core(ui: &mut egui::Ui, cpu: &CpuSeries, profile: &FormatProfile) {
    let t = &cpu.topology;
    let siblings = t
        .ccds
        .iter()
        .flat_map(|c| &c.cores)
        .map(|k| k.lps.len())
        .max()
        .unwrap_or(0)
        .max(1);
    egui::CollapsingHeader::new(cpu_view::per_core_heading(t))
        .id_salt("now-cpu-per-core")
        .default_open(false)
        .show(ui, |ui| {
            // BC-3074: room for the age of a value of the column that is not current.
            let room = |metric: &str, logical: bool| {
                let ids: Vec<SeriesId> = cpu
                    .series
                    .iter()
                    .filter(|(e, s)| {
                        s.metric() == metric
                            && if logical {
                                matches!(e, Some(CpuEntity::Logical { .. }))
                            } else {
                                matches!(e, Some(CpuEntity::Core { .. }))
                            }
                    })
                    .map(|(_, s)| s.id)
                    .collect();
                cpu.room(ui, profile, &ids)
            };
            // BC-600: fixed widths from the widest ordinary text of each column.
            let widths = CoreWidths {
                ratio: widgets::live::unit_width(ui, profile, Unit::Ratio, "cpu.busy")
                    + room("cpu.busy", true),
                // CPU-UI-1: the logical processor's name has the width of the widest, so that the values of a
                // column end at one edge and their heading can end there too.
                name: widgets::live::texts_width(
                    ui,
                    t.ccds
                        .iter()
                        .flat_map(|c| &c.cores)
                        .flat_map(|k| &k.lps)
                        .map(|lp| cpu_view::logical_label(*lp)),
                ),
                // CPU-UI-1: a column is as wide as its heading when that is wider, for heading and values alike.
                clock: widgets::live::texts_width(
                    ui,
                    [
                        profile.mhz(9.99e9),
                        "Eff. clock".to_owned(),
                        cards::RING_HEADINGS[0].to_owned(),
                        cards::RING_HEADINGS[1].to_owned(),
                    ],
                ),
                clock_room: room("cpu.freq.effective", false),
                power: (widgets::live::unit_width(ui, profile, Unit::Watt, "cpu.power.core")
                    + room("cpu.power.core", false))
                .max(widgets::live::texts_width(ui, ["Power"])),
            };
            egui::Grid::new("now-cpu-cores")
                .num_columns(5 + usize::from(t.names_groups()) + siblings)
                .striped(true)
                .spacing(ROW_SPACING)
                .show(ui, |ui| {
                    ui.label(RichText::new("Core").strong());
                    // One group ("All cores", on each processor) is no level to name.
                    if t.names_groups() {
                        ui.label(RichText::new(t.group_heading()).strong());
                    }
                    for s in 0..siblings {
                        let letter = char::from(b'a' + u8::try_from(s % 26).unwrap_or(0));
                        // CPU-UI-1: right-aligned over the values, which follow their names.
                        let cell = widths.name + ui.spacing().item_spacing.x + widths.ratio;
                        widgets::live::head(ui, &format!("CPU {letter}"), cell);
                    }
                    // CPU-UI-1: the headings of the value columns end at the edge of their values.
                    widgets::live::head(ui, "Eff. clock", widths.clock + widths.clock_room);
                    let cx = (cpu.model, profile);
                    cards::ring_heading_cell(ui, cx, 0, Some("effective clock"), widths.clock);
                    cards::ring_heading_cell(ui, cx, 1, Some("effective clock"), widths.clock);
                    widgets::live::head(ui, "Power", widths.power);
                    ui.end_row();
                    for c in &t.ccds {
                        for k in &c.cores {
                            core_row(ui, cpu, profile, (c, k), siblings, &widths);
                            ui.end_row();
                        }
                    }
                });
        });
}

/// The live-value widths of the per-core table's value columns (BC-600).
struct CoreWidths {
    /// The widest logical processor name ("CPU 31").
    name: f32,
    ratio: f32,
    /// The clock's value and range cells.
    clock: f32,
    /// The room for the age of a clock that is not current, in its value cell only (BC-3074).
    clock_room: f32,
    power: f32,
}

/// One row of the per-core table.
fn core_row(
    ui: &mut egui::Ui,
    cpu: &CpuSeries,
    profile: &FormatProfile,
    (c, k): (&cpu_view::Ccd, &cpu_view::Core),
    siblings: usize,
    widths: &CoreWidths,
) {
    let model = cpu.model;
    let core_name = cpu.topology.core_name(c.package, c.ccd, k.core);
    // Clocks in MHz here only, at the resolution HWiNFO shows (UIR-D6).
    let text_and_ids = |metric: &str, at: Option<CpuEntity>, unit: Unit| match cpu.value(metric, at)
    {
        Some((v, id)) if unit == Unit::Hertz => (profile.mhz(v), vec![id]),
        Some((v, id)) => (profile.quantity(unit, metric, v), vec![id]),
        None => (DASH.to_owned(), Vec::new()),
    };
    ui.label(&core_name);
    if cpu.topology.names_groups() {
        ui.label(cpu.topology.label(c.package, c.ccd));
    }
    for s in 0..siblings {
        let Some(&lp) = k.lps.get(s) else {
            widgets::empty_cell(ui);
            continue;
        };
        let at = Some(CpuEntity::Logical {
            package: c.package,
            ccd: c.ccd,
            core: k.core,
            lp,
        });
        let (text, ids) = text_and_ids("cpu.busy", at, Unit::Ratio);
        let cpu_name = cpu_view::logical_label(lp);
        ui.horizontal(|ui| {
            ui.scope(|ui| {
                ui.set_min_width(widths.name);
                ui.label(RichText::new(&cpu_name).weak());
            });
            let shown = current(model, profile, &ids, text);
            let hover = estimated_hover(model, &ids);
            let name = format!("{core_name}: {cpu_name}");
            value_cell(ui, &name, shown, false, hover, widths.ratio);
        });
    }
    let at = Some(CpuEntity::Core {
        package: c.package,
        ccd: c.ccd,
        core: k.core,
    });
    for (metric, label, unit) in [
        ("cpu.freq.effective", "Effective clock", Unit::Hertz),
        ("cpu.power.core", "Power", Unit::Watt),
    ] {
        let (text, ids) = text_and_ids(metric, at, unit);
        let shown = current(model, profile, &ids, text);
        let name = format!("{core_name}: {label}");
        let width = if unit == Unit::Hertz {
            widths.clock + widths.clock_room
        } else {
            widths.power
        };
        value_cell(ui, &name, shown, false, estimated_hover(model, &ids), width);
        if unit == Unit::Hertz {
            // UIR-26: the effective clock's 15-minute minimum and maximum, in MHz as the clock.
            let stats = ids.first().and_then(|id| model.ring_stats(*id));
            let names = cards::ring_names(&name);
            for (name, v) in names
                .iter()
                .zip([stats.map(|s| s.min), stats.map(|s| s.max)])
            {
                let text = v.map_or_else(|| DASH.to_owned(), |v| profile.mhz(v));
                range_cell(ui, name, &text, widths.clock);
            }
        }
    }
}

/// The collapsed scheduler table: one row per counter, one column for the package (and the whole system) and one
/// per CCD; on several processors (DEC-190) one column per processor, then "System" for the machine's counters, then
/// one per group. Then, under "Other values", the CPU values no other part of the card shows (package clock,
/// non-core power, energies, ...).
fn scheduler(ui: &mut egui::Ui, cpu: &CpuSeries, profile: &FormatProfile, ccds: &[(u16, u16)]) {
    let several = cpu.several();
    let mut headings: Vec<String> = if several {
        cpu.packages
            .iter()
            .map(|p| processor_label(*p))
            .chain(["System".to_owned()])
            .collect()
    } else {
        vec!["Package".to_owned()]
    };
    let firsts = headings.len();
    headings.extend(
        ccds.iter()
            .map(|&(package, ccd)| cpu.topology.label(package, ccd)),
    );
    let mut rows: Vec<(&str, Vec<Option<&SeriesInfo>>)> =
        SCHEDULER_METRICS
            .iter()
            .map(|&(metric, label)| {
                let mut cells: Vec<Option<&SeriesInfo>> = if several {
                    cpu.packages
                        .iter()
                        .map(|&package| cpu.first(metric, Some(CpuEntity::Package { package })))
                        .chain([cpu.first(metric, None)])
                        .collect()
                } else {
                    vec![
                        cpu.first(metric, cpu.pkg())
                            .or_else(|| cpu.first(metric, None)),
                    ]
                };
                cells.extend(ccds.iter().map(|&(package, ccd)| {
                    cpu.first(metric, Some(CpuEntity::Ccd { package, ccd }))
                }));
                (label, cells)
            })
            .filter(|(_, cells)| cells.iter().any(Option::is_some))
            .collect();
    // The "System" column of several processors only when a counter has a value there.
    if several
        && !rows
            .iter()
            .any(|(_, c)| c.get(firsts - 1).is_some_and(Option::is_some))
    {
        headings.remove(firsts - 1);
        for (_, cells) in &mut rows {
            cells.remove(firsts - 1);
        }
    }
    let rest = cpu.more();
    if rows.is_empty() && rest.is_empty() {
        return;
    }
    egui::CollapsingHeader::new(SCHEDULER)
        .id_salt("now-cpu-scheduler")
        .default_open(false)
        .show(ui, |ui| {
            if !rows.is_empty() {
                counters(ui, cpu, profile, &headings, rows);
            }
            if !rest.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new(OTHER_VALUES).strong());
                other_values(ui, cpu, profile, &rest);
            }
        });
}

/// The text of the latest value of `info`, with its age when stale.
fn series_text(cpu: &CpuSeries, profile: &FormatProfile, info: &SeriesInfo) -> (String, bool) {
    let text = cpu.model.last_value(info.id).map_or_else(
        || DASH.to_owned(),
        |v| match info.metric() {
            // Perfy's bitmask of throttle reasons, in words.
            "cpu.throttle" => cpu_view::throttle_text(v),
            metric => profile.quantity(info.desc.unit, metric, v),
        },
    );
    current(cpu.model, profile, &[info.id], text)
}

fn counters(
    ui: &mut egui::Ui,
    cpu: &CpuSeries,
    profile: &FormatProfile,
    headings: &[String],
    rows: Vec<(&str, Vec<Option<&SeriesInfo>>)>,
) {
    // CPU-UI-1: a column is as wide as its widest value and its heading, so that the heading ends at the edge of the
    // values: the package column (one per processor on several), then one per CCD.
    let column_widths: Vec<f32> = headings
        .iter()
        .enumerate()
        .map(|(i, heading)| {
            let values = rows
                .iter()
                .filter_map(|(_, cells)| cells.get(i).copied().flatten())
                .map(|info| width_of(ui, cpu, profile, info))
                .fold(0.0, f32::max);
            values.max(widgets::live::texts_width(ui, [heading]))
        })
        .collect();
    egui::Grid::new("now-cpu-scheduler-grid")
        .num_columns(1 + headings.len())
        .striped(true)
        .spacing(ROW_SPACING)
        .show(ui, |ui| {
            widgets::empty_cell(ui);
            for (heading, width) in headings.iter().zip(&column_widths) {
                widgets::live::head(ui, heading, *width);
            }
            ui.end_row();
            for (label, cells) in rows {
                ui.label(label);
                for (cell, width) in cells.into_iter().zip(&column_widths) {
                    let Some(info) = cell else {
                        widgets::empty_cell(ui);
                        continue;
                    };
                    let name = format!("{}: {label}", info.entity_label);
                    let hover = source_hover(cpu.model, profile, info);
                    value_cell(
                        ui,
                        &name,
                        series_text(cpu, profile, info),
                        false,
                        Some(&hover),
                        *width,
                    );
                }
                ui.end_row();
            }
        });
}

fn other_values(ui: &mut egui::Ui, cpu: &CpuSeries, profile: &FormatProfile, rest: &[&SeriesInfo]) {
    egui::Grid::new("now-cpu-other-grid")
        .num_columns(2)
        .spacing(ROW_SPACING)
        .show(ui, |ui| {
            for info in rest {
                let caption = info.caption();
                let mut hover = source_hover(cpu.model, profile, info);
                if info.metric() == "cpu.power.package" {
                    // LUI-18: the energy meter's package power, apart from the SDK's PPT, says which it is.
                    ui.label(format!("{}: {PACKAGE_POWER}", info.entity_label));
                    hover = format!("{PACKAGE_POWER_TOOLTIP}\n{hover}");
                } else {
                    // BC-332: an amount per tick names its interval.
                    ui.label(cards::amount_label(cpu.model, info, &caption));
                }
                if cards::is_amount(info) {
                    hover = format!("{hover}\n{}", cards::AMOUNT_HOVER);
                }
                value_cell(
                    ui,
                    &caption,
                    series_text(cpu, profile, info),
                    false,
                    Some(&hover),
                    width_of(ui, cpu, profile, info),
                );
                ui.end_row();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// LC-14: one unit per pair; MHz as soon as a clock is below 1 GHz, as the package row and Settings say
    /// ("0.20 / 1.16 GHz" read beside "227 MHz max").
    #[test]
    fn clocks_below_one_gigahertz_read_in_megahertz() {
        let p = FormatProfile::en_us();
        assert_eq!(clock_text(&p, (1.98e9, 3.47e9)), "1.98 / 3.47\u{a0}GHz");
        assert_eq!(
            clock_text(&p, (0.2e9, 1.16e9)),
            format!("200 / {}\u{a0}MHz", p.number(1160.0, 0))
        );
        assert_eq!(clock_text(&p, (0.07e9, 0.23e9)), "70 / 230\u{a0}MHz");
    }

    /// UIR-22: Tctl reads against the HTC limit with its headroom, or how far it is over.
    #[test]
    fn tctl_reads_with_its_headroom_or_excess() {
        let p = FormatProfile::en_us();
        assert_eq!(
            tctl_text(&p, 73.8, 95.0),
            "73.8\u{a0}°C of 95.0\u{a0}°C (21.2\u{a0}°C headroom)"
        );
        assert_eq!(
            tctl_text(&p, 96.5, 95.0),
            "96.5\u{a0}°C of 95.0\u{a0}°C (1.5\u{a0}°C over)"
        );
    }

    /// BC-2854 (LV-10): a difference that rounds to 0.0 °C reads "at the limit", on either side of it ("95.0 °C of
    /// 95.0 °C (0.0 °C over)" was shown); "over" and "headroom" from 0.05 °C.
    #[test]
    fn tctl_at_its_limit_reads_at_the_limit() {
        let p = FormatProfile::en_us();
        for tctl in [95.0, 95.04, 94.96] {
            assert_eq!(
                tctl_text(&p, tctl, 95.0),
                "95.0\u{a0}°C of 95.0\u{a0}°C (at the limit)",
                "{tctl}"
            );
        }
        assert_eq!(
            tctl_text(&p, 95.1, 95.0),
            "95.1\u{a0}°C of 95.0\u{a0}°C (0.1\u{a0}°C over)"
        );
        assert_eq!(
            tctl_text(&p, 94.9, 95.0),
            "94.9\u{a0}°C of 95.0\u{a0}°C (0.1\u{a0}°C headroom)"
        );
    }

    /// UIR-22: the share of a limit is written as a whole percentage; no share without a positive limit.
    #[test]
    fn shares_of_limits_are_whole_percentages() {
        let p = FormatProfile::en_us();
        assert_eq!(
            cards::share_text(&p, 102.0, 200.0).as_deref(),
            Some("51\u{a0}%")
        );
        assert_eq!(cards::share_text(&p, 1.0, 0.0), None);
        assert_eq!(cards::share_text(&p, f64::NAN, 200.0), None);
    }
}
