//! The probes: every collector-placed (C) source of docs/design/sensors.md section 2, called once.
//!
//! Each probe yields one [`ProbeResult`] (source, ok, error code, duration of the API calls in ms,
//! facts and value ranges). Durations exclude the deliberate waits between two samples. No probe
//! reads a serial number, UUID, MAC address, user or computer name; SIDs are redacted to their
//! well-known form before they are recorded.

use crate::json::{Json, hex32, obj};
use crate::redact::redact_sid;
use perfy_win::{
    Error, battery, cpu, d3dkmt, emi, net, nt, pci, pdh, power, process, smbios, storage, wlan,
};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// Whether the probe runs before or after the collector's mitigation policies were applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Baseline,
    Mitigated,
}

impl Phase {
    pub fn name(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::Mitigated => "mitigated",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProbeResult {
    pub source: String,
    pub phase: Phase,
    pub ok: bool,
    pub error: Option<Error>,
    pub duration_ms: f64,
    pub facts: Vec<(String, Json)>,
}

impl ProbeResult {
    pub fn to_json(&self) -> Json {
        let error = match &self.error {
            None => Json::Null,
            Some(e) => obj([
                ("class", e.class().into()),
                (
                    "code",
                    e.code().map(|(_, c)| hex32(c)).unwrap_or(Json::Null),
                ),
                ("api", e.api().into()),
                ("message", e.to_string().into()),
            ]),
        };
        obj([
            ("source", self.source.as_str().into()),
            ("phase", self.phase.name().into()),
            ("ok", self.ok.into()),
            ("error", error),
            ("duration_ms", self.duration_ms.into()),
            ("facts", Json::Obj(self.facts.clone())),
        ])
    }
}

/// Accumulates one probe: timed API calls, facts, and the first error.
pub struct Probe {
    source: String,
    phase: Phase,
    elapsed: Duration,
    facts: Vec<(String, Json)>,
    /// Items (adapters, disks, interfaces) that failed while others may have succeeded.
    item_failures: usize,
    first_item_error: Option<Error>,
}

impl Probe {
    fn new(source: &str, phase: Phase) -> Self {
        Self {
            source: source.to_owned(),
            phase,
            elapsed: Duration::ZERO,
            facts: Vec::new(),
            item_failures: 0,
            first_item_error: None,
        }
    }

    /// Runs `f` and adds its duration to the probe's API time.
    pub fn time<T>(&mut self, f: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let v = f();
        self.elapsed += start.elapsed();
        v
    }

    pub fn fact(&mut self, key: &str, value: impl Into<Json>) {
        self.facts.push((key.to_owned(), value.into()));
    }

    /// Records a failed item (the probe fails, the other items are still reported).
    fn item_error(&mut self, e: &Error) -> Json {
        self.item_failures += 1;
        if self.first_item_error.is_none() {
            self.first_item_error = Some(e.clone());
        }
        error_json(e)
    }

    fn finish(self, outcome: Result<(), Error>) -> ProbeResult {
        let error = outcome.err().or(self.first_item_error);
        ProbeResult {
            source: self.source,
            phase: self.phase,
            ok: error.is_none(),
            error,
            duration_ms: self.elapsed.as_secs_f64() * 1000.0,
            facts: self.facts,
        }
    }
}

fn error_json(e: &Error) -> Json {
    obj([
        ("class", e.class().into()),
        (
            "code",
            e.code().map(|(_, c)| hex32(c)).unwrap_or(Json::Null),
        ),
        ("api", e.api().into()),
    ])
}

/// Runs one probe; a panic inside it becomes a failed result instead of ending the run.
pub fn run(
    source: &str,
    phase: Phase,
    f: impl FnOnce(&mut Probe) -> Result<(), Error>,
) -> ProbeResult {
    let mut probe = Probe::new(source, phase);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&mut probe)));
    match outcome {
        Ok(r) => probe.finish(r),
        Err(_) => probe.finish(Err(Error::Malformed {
            api: "perfy-probe",
            what: "the probe panicked",
        })),
    }
}

/// Minimum, maximum and count of a set of readings.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Range {
    pub min: f64,
    pub max: f64,
    pub count: u64,
}

impl Range {
    pub fn add(&mut self, v: f64) {
        if !v.is_finite() {
            return;
        }
        if self.count == 0 {
            self.min = v;
            self.max = v;
        } else {
            self.min = self.min.min(v);
            self.max = self.max.max(v);
        }
        self.count += 1;
    }

    pub fn json(&self, unit: &str) -> Json {
        if self.count == 0 {
            return obj([("count", 0u64.into()), ("unit", unit.into())]);
        }
        obj([
            ("count", self.count.into()),
            ("min", self.min.into()),
            ("max", self.max.into()),
            ("unit", unit.into()),
        ])
    }
}

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
const MIB: f64 = 1024.0 * 1024.0;

// ---------------------------------------------------------------------------------------------------
// Context

pub fn os_version(phase: Phase) -> ProbeResult {
    run("os.version", phase, |p| {
        let v = p.time(nt::os_version)?;
        p.fact("major", v.major);
        p.fact("minor", v.minor);
        p.fact("build", v.build);
        p.fact("layout_allowed", nt::layout_allowed(v.build));
        p.fact("layout_check", layout_check_fact(nt::check_own_layout()));
        Ok(())
    })
}

/// The `layout_check` fact (PG-02): whether the hand-written class-5 layout reads a snapshot of this build by the
/// facts every build holds (`nt::check_own_layout`), on any build, so a tester on a build outside the allow-list
/// (`layout_allowed` false) reports whether the process source could read it: `passed`, the stable name of the first
/// check that failed, or why the snapshot was not read. Its failure is a fact, never the probe's error.
fn layout_check_fact(check: Result<nt::LayoutCheck, Error>) -> String {
    match check {
        Ok(nt::LayoutCheck::Passed { .. }) => "passed".to_owned(),
        Ok(nt::LayoutCheck::Failed(item)) => format!("failed: {}", item.name()),
        Err(e) => format!("not read: {e}"),
    }
}

pub fn token(phase: Phase) -> ProbeResult {
    run("process.token", phase, |p| {
        let t = p.time(process::token_dump)?;
        p.fact("user", redact_sid(&t.user));
        p.fact("elevated", t.elevated);
        p.fact("elevation_type", t.elevation_type);
        p.fact("integrity", t.integrity.as_deref().map(redact_sid));
        p.fact("session_id", t.session_id);
        let groups: Vec<Json> = t
            .groups
            .iter()
            .map(|(sid, attrs)| {
                obj([
                    ("sid", redact_sid(sid).into()),
                    ("attributes", hex32(*attrs)),
                ])
            })
            .collect();
        p.fact("groups", Json::Arr(groups));
        let privileges: Vec<Json> = t
            .privileges
            .iter()
            .map(|(name, attrs)| {
                obj([
                    ("name", name.as_str().into()),
                    ("enabled", (attrs & 2 != 0).into()),
                    ("attributes", hex32(*attrs)),
                ])
            })
            .collect();
        p.fact("privileges", Json::Arr(privileges));
        Ok(())
    })
}

// ---------------------------------------------------------------------------------------------------
// PDH

/// One PDH set: source suffix, English counter paths, and whether instance names are recorded.
struct PdhSet {
    source: &'static str,
    counters: &'static [&'static str],
    record_instances: bool,
}

const PDH_SETS: &[PdhSet] = &[
    PdhSet {
        source: "pdh.processor_information",
        counters: &[
            "\\Processor Information(*)\\% Processor Time",
            "\\Processor Information(*)\\% Processor Utility",
            "\\Processor Information(*)\\% Privileged Time",
            "\\Processor Information(*)\\% DPC Time",
            "\\Processor Information(*)\\% Interrupt Time",
            "\\Processor Information(*)\\% Processor Performance",
            "\\Processor Information(*)\\Processor Frequency",
            "\\Processor Information(*)\\Performance Limit Flags",
            "\\Processor Information(*)\\% Performance Limit",
            "\\Processor Information(*)\\Parking Status",
            "\\Processor Information(*)\\% C1 Time",
            "\\Processor Information(*)\\% C2 Time",
            "\\Processor Information(*)\\% C3 Time",
        ],
        record_instances: false,
    },
    PdhSet {
        source: "pdh.memory",
        counters: &[
            "\\Memory\\Available Bytes",
            "\\Memory\\Committed Bytes",
            "\\Memory\\Commit Limit",
            "\\Memory\\% Committed Bytes In Use",
            "\\Memory\\Pages Input/sec",
            "\\Memory\\Page Reads/sec",
            "\\Memory\\Pages Output/sec",
            "\\Memory\\Transition Pages RePurposed/sec",
            "\\Memory\\Standby Cache Reserve Bytes",
            "\\Memory\\Standby Cache Normal Priority Bytes",
            "\\Memory\\Standby Cache Core Bytes",
            "\\Memory\\Modified Page List Bytes",
            "\\Memory\\Free & Zero Page List Bytes",
            "\\Memory\\Long-Term Average Standby Cache Lifetime (s)",
        ],
        record_instances: false,
    },
    PdhSet {
        source: "pdh.paging_file",
        counters: &["\\Paging File(*)\\% Usage"],
        record_instances: false,
    },
    PdhSet {
        source: "pdh.gpu_engine",
        counters: &[
            "\\GPU Engine(*)\\Utilization Percentage",
            "\\GPU Engine(*)\\Running Time",
        ],
        record_instances: false,
    },
    PdhSet {
        source: "pdh.gpu_adapter_memory",
        counters: &[
            "\\GPU Adapter Memory(*)\\Dedicated Usage",
            "\\GPU Adapter Memory(*)\\Shared Usage",
            "\\GPU Adapter Memory(*)\\Total Committed",
        ],
        record_instances: false,
    },
    PdhSet {
        source: "pdh.gpu_local_adapter_memory",
        counters: &["\\GPU Local Adapter Memory(*)\\Local Usage"],
        record_instances: false,
    },
    PdhSet {
        source: "pdh.gpu_non_local_adapter_memory",
        counters: &["\\GPU Non Local Adapter Memory(*)\\Non Local Usage"],
        record_instances: false,
    },
    PdhSet {
        source: "pdh.gpu_process_memory",
        counters: &[
            "\\GPU Process Memory(*)\\Dedicated Usage",
            "\\GPU Process Memory(*)\\Shared Usage",
            "\\GPU Process Memory(*)\\Local Usage",
            "\\GPU Process Memory(*)\\Non Local Usage",
            "\\GPU Process Memory(*)\\Total Committed",
        ],
        record_instances: false,
    },
    PdhSet {
        source: "pdh.energy_meter",
        counters: &[
            "\\Energy Meter(*)\\Energy",
            "\\Energy Meter(*)\\Power",
            "\\Energy Meter(*)\\Time",
        ],
        record_instances: true,
    },
    PdhSet {
        source: "pdh.physical_disk",
        counters: &[
            "\\PhysicalDisk(*)\\% Idle Time",
            "\\PhysicalDisk(*)\\Avg. Disk sec/Read",
            "\\PhysicalDisk(*)\\Avg. Disk sec/Write",
            "\\PhysicalDisk(*)\\Current Disk Queue Length",
            "\\PhysicalDisk(*)\\Disk Read Bytes/sec",
            "\\PhysicalDisk(*)\\Disk Write Bytes/sec",
            "\\PhysicalDisk(*)\\Disk Reads/sec",
            "\\PhysicalDisk(*)\\Disk Writes/sec",
        ],
        record_instances: true,
    },
];

/// The counter name after the last backslash.
fn counter_name(path: &str) -> &str {
    path.rsplit('\\').next().unwrap_or(path)
}

/// Every PDH set: one query per set, two collections `interval` apart (rate counters need both).
///
/// With `provider_free` (a privileged run, SG1-F15) the queries come from
/// `Query::open_without_provider_dlls`, and a set with a v1 Perflib object (`\Memory`, `\Paging File`,
/// `\PhysicalDisk`) is recorded as unsupported without opening a query, so that no Perflib provider DLL
/// is loaded into an elevated or SYSTEM process.
pub fn pdh_sets(phase: Phase, interval: Duration, provider_free: bool) -> Vec<ProbeResult> {
    struct Open {
        probe: Probe,
        query: Option<pdh::Query>,
        counters: Vec<(&'static str, Result<pdh::CounterId, Error>)>,
        setup_error: Option<Error>,
    }
    let mut open: Vec<(&PdhSet, Open)> = PDH_SETS
        .iter()
        .map(|set| {
            let mut state = Open {
                probe: Probe::new(set.source, phase),
                query: None,
                counters: Vec::new(),
                setup_error: None,
            };
            if provider_free && !set.counters.iter().all(|c| pdh::is_provider_free(c)) {
                state.setup_error = Some(Error::Unsupported {
                    api: "PdhAddEnglishCounterW",
                    what: "a v1 Perflib object in a privileged run (SG1-F15)",
                });
                return (set, state);
            }
            let open = if provider_free {
                pdh::Query::open_without_provider_dlls
            } else {
                pdh::Query::open
            };
            match state.probe.time(open) {
                Ok(mut q) => {
                    for path in set.counters {
                        let c = state.probe.time(|| q.add_english(path));
                        state.counters.push((path, c));
                    }
                    if let Err(e) = state.probe.time(|| q.collect()) {
                        state.setup_error = Some(e);
                    }
                    state.query = Some(q);
                }
                Err(e) => state.setup_error = Some(e),
            }
            (set, state)
        })
        .collect();
    std::thread::sleep(interval);
    let mut out = Vec::new();
    for (set, mut st) in open.drain(..) {
        let result = (|| -> Result<(), Error> {
            if let Some(e) = st.setup_error.take() {
                return Err(e);
            }
            let Some(mut q) = st.query.take() else {
                return Ok(());
            };
            st.probe.time(|| q.collect())?;
            let mut counters = Vec::new();
            let mut instances: Vec<String> = Vec::new();
            for (path, id) in &st.counters {
                let name = counter_name(path);
                let id = match id {
                    Ok(id) => *id,
                    Err(e) => {
                        let ej = st.probe.item_error(e);
                        counters.push(obj([
                            ("counter", name.into()),
                            ("ok", false.into()),
                            ("error", ej),
                        ]));
                        continue;
                    }
                };
                match st.probe.time(|| q.read_array(id)) {
                    Ok(samples) => {
                        let mut range = Range::default();
                        let mut invalid = 0usize;
                        let mut first_status = None;
                        for s in &samples {
                            if s.is_valid() {
                                range.add(s.value);
                            } else {
                                invalid += 1;
                                first_status.get_or_insert(s.status);
                            }
                        }
                        if set.record_instances && instances.is_empty() {
                            instances = samples.iter().map(|s| s.instance.clone()).collect();
                        }
                        counters.push(obj([
                            ("counter", name.into()),
                            ("ok", true.into()),
                            ("instances", samples.len().into()),
                            ("invalid", invalid.into()),
                            (
                                "first_invalid_status",
                                first_status.map(hex32).unwrap_or(Json::Null),
                            ),
                            ("values", range.json("")),
                        ]));
                    }
                    Err(e) => {
                        let ej = st.probe.item_error(&e);
                        counters.push(obj([
                            ("counter", name.into()),
                            ("ok", false.into()),
                            ("error", ej),
                        ]));
                    }
                }
            }
            st.probe.fact("counters", Json::Arr(counters));
            if set.record_instances {
                st.probe.fact("instance_names", Json::from(instances));
            }
            Ok(())
        })();
        out.push(st.probe.finish(result));
    }
    out
}

// ---------------------------------------------------------------------------------------------------
// NtQuerySystemInformation

pub fn ntqsi_class2(phase: Phase, interval: Duration) -> ProbeResult {
    run("ntqsi.class2_performance", phase, |p| {
        let raw = p.time(|| nt::query_raw(2, 1024))?;
        p.fact("returned_bytes", raw.bytes().len());
        let a = p.time(nt::system_performance)?;
        let t0 = Instant::now();
        std::thread::sleep(interval);
        let b = p.time(nt::system_performance)?;
        let secs = t0.elapsed().as_secs_f64();
        let rate = |x: u32, y: u32| f64::from(y.wrapping_sub(x)) / secs;
        p.fact(
            "context_switches_per_s",
            rate(a.context_switches, b.context_switches),
        );
        p.fact("system_calls_per_s", rate(a.system_calls, b.system_calls));
        p.fact("committed_gib", f64::from(b.committed_pages) * 4096.0 / GIB);
        p.fact(
            "commit_limit_gib",
            f64::from(b.commit_limit_pages) * 4096.0 / GIB,
        );
        p.fact("available_gib", f64::from(b.available_pages) * 4096.0 / GIB);
        Ok(())
    })
}

/// Class 5, and class 88 for every process of the snapshot.
pub fn ntqsi_processes(phase: Phase) -> Vec<ProbeResult> {
    let mut snapshot = Vec::new();
    let class5 = run("ntqsi.class5_processes", phase, |p| {
        let procs = p.time(nt::processes)?;
        let threads: usize = procs.iter().map(|x| x.threads.len()).sum();
        let ready = procs
            .iter()
            .flat_map(|x| &x.threads)
            .filter(|t| t.is_ready())
            .count();
        let ws: u64 = procs.iter().map(|x| x.info.working_set).sum();
        let me = u64::from(std::process::id());
        let own = procs.iter().find(|x| x.info.pid == me);
        let compression = procs.iter().find(|x| x.image_name == "Memory Compression");
        p.fact("processes", procs.len());
        p.fact("threads", threads);
        p.fact("ready_threads", ready);
        p.fact(
            "sessions",
            procs
                .iter()
                .map(|x| x.info.session_id)
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
        );
        p.fact("working_set_sum_gib", ws as f64 / GIB);
        p.fact("own_process_listed", own.is_some());
        p.fact(
            "own_cycle_time_nonzero",
            own.is_some_and(|x| x.info.cycle_time > 0),
        );
        p.fact(
            "own_io_other_operations_nonzero",
            own.is_some_and(|x| x.info.other_operations > 0),
        );
        p.fact("memory_compression_listed", compression.is_some());
        p.fact(
            "memory_compression_working_set_mib",
            compression.map(|x| x.info.working_set as f64 / MIB),
        );
        snapshot = procs.iter().map(|x| x.info.pid).collect();
        Ok(())
    });
    let class88 = run("ntqsi.class88_process_id", phase, |p| {
        if snapshot.is_empty() {
            return Err(Error::Unsupported {
                api: "NtQuerySystemInformation",
                what: "class 88 without a class-5 snapshot",
            });
        }
        let mut ok = 0usize;
        let mut gone = 0usize;
        let mut codes: BTreeMap<String, usize> = BTreeMap::new();
        let mut first: Option<Error> = None;
        let mut nt_paths = 0usize;
        for pid in snapshot.iter().copied().filter(|&pid| pid != 0) {
            match p.time(|| nt::process_image_name(pid)) {
                Ok(name) => {
                    ok += 1;
                    if name.starts_with("\\Device\\") {
                        nt_paths += 1;
                    }
                }
                // STATUS_INVALID_CID: the process exited after the snapshot.
                Err(e) if e.code() == Some((perfy_win::CodeKind::NtStatus, 0xC000_000B)) => {
                    gone += 1
                }
                Err(e) => {
                    *codes
                        .entry(
                            e.class().to_owned()
                                + " "
                                + &format!("{:08X}", e.code().map_or(0, |c| c.1)),
                        )
                        .or_default() += 1;
                    first.get_or_insert(e);
                }
            }
        }
        let calls = ok + gone + codes.values().sum::<usize>();
        p.fact("queried", calls);
        p.fact("ok", ok);
        p.fact("nt_device_paths", nt_paths);
        p.fact("exited_meanwhile", gone);
        p.fact(
            "failures",
            Json::Obj(codes.into_iter().map(|(k, v)| (k, v.into())).collect()),
        );
        p.fact(
            "mean_us_per_call",
            p.elapsed.as_secs_f64() * 1e6 / calls.max(1) as f64,
        );
        match first {
            Some(e) => Err(e),
            None => Ok(()),
        }
    });
    vec![class5, class88]
}

pub fn ntqsi_class80(phase: Phase) -> ProbeResult {
    run("ntqsi.class80_memory_lists", phase, |p| {
        let raw = p.time(|| nt::query_raw(nt::SYSTEM_MEMORY_LIST_INFORMATION_CLASS, 256))?;
        p.fact("returned_bytes", raw.bytes().len());
        let m = p.time(nt::memory_lists)?;
        let mib = |pages: u64| pages as f64 * 4096.0 / MIB;
        let sb = &m.standby_by_priority;
        p.fact("zero_mib", mib(m.zero_pages));
        p.fact("free_mib", mib(m.free_pages));
        p.fact("modified_mib", mib(m.modified_pages));
        p.fact("standby_reserve_mib", mib(sb[..5].iter().sum()));
        p.fact("standby_normal_mib", mib(sb[5]));
        p.fact("standby_core_mib", mib(sb[6] + sb[7]));
        p.fact(
            "repurposed_pages_total",
            m.repurposed_by_priority.iter().sum::<u64>(),
        );
        Ok(())
    })
}

// ---------------------------------------------------------------------------------------------------
// CPU

fn masks_count(m: &[cpu::GroupMask]) -> u32 {
    m.iter().map(cpu::GroupMask::count).sum()
}

pub fn cpu_topology(phase: Phase) -> ProbeResult {
    run("cpu.topology", phase, |p| {
        let t = p.time(cpu::topology)?;
        p.fact("logical_processors", t.logical_processors());
        p.fact("cores", t.cores.len());
        p.fact("smt_cores", t.cores.iter().filter(|c| c.smt).count());
        p.fact("dies", t.dies.len());
        p.fact("packages", t.packages.len());
        p.fact("numa_nodes", t.numa_nodes.len());
        let classes: std::collections::BTreeSet<u8> =
            t.cores.iter().map(|c| c.efficiency_class).collect();
        p.fact(
            "efficiency_classes",
            Json::from(classes.into_iter().collect::<Vec<_>>()),
        );
        let l3: Vec<Json> = t
            .caches
            .iter()
            .filter(|c| c.level == 3)
            .map(|c| {
                let first = c.processors.first().map(|g| g.mask.trailing_zeros());
                obj([
                    ("size_mib", (f64::from(c.size_bytes) / MIB).into()),
                    ("logical_processors", masks_count(&c.processors).into()),
                    ("first_logical_processor", first.into()),
                ])
            })
            .collect();
        p.fact("l3_caches", Json::Arr(l3));
        let dies: Vec<Json> = t.dies.iter().map(|d| Json::from(masks_count(d))).collect();
        p.fact("logical_processors_per_die", Json::Arr(dies));
        Ok(())
    })
}

pub fn cpu_sets(phase: Phase) -> ProbeResult {
    run("cpu.sets", phase, |p| {
        let s = p.time(cpu::cpu_sets)?;
        p.fact("cpu_sets", s.len());
        p.fact("parked", s.iter().filter(|c| c.parked()).count());
        let set = |f: fn(&cpu::CpuSet) -> u8| {
            Json::from(
                s.iter()
                    .map(f)
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .collect::<Vec<_>>(),
            )
        };
        p.fact("last_level_cache_indices", set(|c| c.last_level_cache));
        p.fact("scheduling_classes", set(|c| c.scheduling_class));
        p.fact("efficiency_classes", set(|c| c.efficiency_class));
        Ok(())
    })
}

pub fn energy_meters(phase: Phase, interval: Duration) -> ProbeResult {
    run("emi", phase, |p| {
        let paths = p.time(emi::meter_paths)?;
        p.fact("interfaces", paths.len());
        let mut meters = Vec::new();
        let mut opened = Vec::new();
        for (i, path) in paths.iter().enumerate() {
            match p.time(|| emi::Meter::open(path)) {
                Ok(m) => meters.push((i, m)),
                Err(e) => {
                    let ej = p.item_error(&e);
                    opened.push(obj([("index", i.into()), ("error", ej)]));
                }
            }
        }
        if !opened.is_empty() {
            p.fact("open_failures", Json::Arr(opened));
        }
        let first: Vec<_> = meters.iter().map(|(_, m)| p.time(|| m.measure())).collect();
        std::thread::sleep(interval);
        let second: Vec<_> = meters.iter().map(|(_, m)| p.time(|| m.measure())).collect();
        let mut channels = Vec::new();
        let mut core_w = Range::default();
        let mut package_w = None;
        let mut versions = std::collections::BTreeSet::new();
        for (((i, m), a), b) in meters.iter().zip(first).zip(second) {
            versions.insert(m.version);
            let (a, b) = match (a, b) {
                (Ok(a), Ok(b)) => (a, b),
                (Err(e), _) | (_, Err(e)) => {
                    let ej = p.item_error(&e);
                    channels.push(obj([("meter", (*i).into()), ("error", ej)]));
                    continue;
                }
            };
            for ((c, x), y) in m.metadata.channels.iter().zip(&a).zip(&b) {
                let w = emi::power_watts(*x, *y);
                if c.name.ends_with("_PKG") {
                    package_w = w;
                } else if let Some(w) = w {
                    core_w.add(w);
                }
                channels.push(obj([
                    ("meter", (*i).into()),
                    ("channel", c.name.as_str().into()),
                    ("unit", c.unit.into()),
                    ("energy_j", y.joules().into()),
                    ("power_w", w.into()),
                ]));
            }
        }
        p.fact(
            "versions",
            Json::from(versions.into_iter().collect::<Vec<_>>()),
        );
        p.fact("oem", meters.first().map(|(_, m)| m.metadata.oem.clone()));
        p.fact("package_power_w", package_w);
        p.fact("core_power_w", core_w.json("W"));
        p.fact("channels", Json::Arr(channels));
        Ok(())
    })
}

// ---------------------------------------------------------------------------------------------------
// D3DKMT

pub fn d3dkmt(phase: Phase) -> Vec<ProbeResult> {
    let mut adapters = Vec::new();
    let mut out = vec![run("d3dkmt.enum_adapters", phase, |p| {
        adapters = p.time(d3dkmt::adapters)?;
        let mut list = Vec::new();
        for (i, a) in adapters.iter().enumerate() {
            match p.time(|| a.adapter_type()) {
                Ok(flags) => list.push(obj([
                    ("index", i.into()),
                    ("type_flags", hex32(flags)),
                    ("type_bits", d3dkmt::adapter_type::names(flags).into()),
                    ("class", d3dkmt::classify(flags).name().into()),
                    ("hardware_render", d3dkmt::is_hardware_render(flags).into()),
                    ("sources", a.sources.into()),
                ])),
                Err(e) => {
                    let ej = p.item_error(&e);
                    list.push(obj([("index", i.into()), ("error", ej)]));
                }
            }
        }
        p.fact("adapters", Json::Arr(list));
        Ok(())
    })];
    let hw: Vec<(usize, &d3dkmt::Adapter)> = adapters
        .iter()
        .enumerate()
        .filter(|(_, a)| a.adapter_type().is_ok_and(d3dkmt::is_hardware_render))
        .collect();
    type Query = fn(&d3dkmt::Adapter) -> Result<Vec<(&'static str, Json)>, Error>;
    let queries: &[(&str, Query)] = &[
        ("d3dkmt.device_ids", |a| {
            let d = a.device_ids(0)?;
            Ok(vec![
                ("vendor", hex32(d.vendor)),
                ("device", hex32(d.device)),
                ("revision", hex32(d.revision)),
                ("bus_type", d.bus_type.into()),
            ])
        }),
        ("d3dkmt.pnp_key", |a| {
            // The instance suffix after VEN/DEV is not written out: only its presence and length.
            let key = a.pnp_key(0)?;
            let id = d3dkmt::instance_id_from_key(&key);
            let enumerator = id.split('\\').next().unwrap_or("").to_owned();
            let vd = pci::parse_ven_dev(id);
            Ok(vec![
                ("key_is_registry_path", key.starts_with('\\').into()),
                ("enumerator", enumerator.into()),
                (
                    "vendor",
                    vd.map(|v| hex32(v.0.into())).unwrap_or(Json::Null),
                ),
                (
                    "device",
                    vd.map(|v| hex32(v.1.into())).unwrap_or(Json::Null),
                ),
                ("instance_id_length", id.len().into()),
            ])
        }),
        ("d3dkmt.adapter_perfdata", |a| {
            let d = a.perf_data(0)?;
            Ok(vec![
                (
                    "temperature_c",
                    (f64::from(d.temperature_deci_c) / 10.0).into(),
                ),
                ("fan_rpm", d.fan_rpm.into()),
                ("power_raw", d.power.into()),
                ("memory_frequency_hz", d.memory_frequency.into()),
                ("max_memory_frequency_hz", d.max_memory_frequency.into()),
            ])
        }),
        ("d3dkmt.wddm_2_7_caps", |a| {
            let c = a.wddm_2_7_caps()?;
            Ok(vec![
                ("caps", hex32(c)),
                ("hags_supported", (c & 1 != 0).into()),
                ("hags_enabled", (c & 2 != 0).into()),
            ])
        }),
        ("d3dkmt.segment_sizes", |a| {
            let s = a.segment_sizes()?;
            Ok(vec![
                ("dedicated_video_bytes", s.dedicated_video.into()),
                ("dedicated_system_bytes", s.dedicated_system.into()),
                ("shared_system_bytes", s.shared_system.into()),
            ])
        }),
        ("d3dkmt.statistics", |a| {
            let st = a.statistics()?;
            let mut segments = Vec::new();
            for id in 0..st.segments.min(16) {
                segments.push(match a.segment_statistics(id) {
                    Ok(s) => obj([
                        ("segment", id.into()),
                        ("commit_limit_bytes", s.commit_limit.into()),
                        ("committed_bytes", s.bytes_committed.into()),
                        ("resident_bytes", s.bytes_resident.into()),
                        ("evicted_bytes", s.total_bytes_evicted.into()),
                        ("aperture", s.aperture.into()),
                    ]),
                    Err(e) => obj([("segment", id.into()), ("error", error_json(&e))]),
                });
            }
            Ok(vec![
                ("segments", st.segments.into()),
                ("nodes", st.nodes.into()),
                ("segment_statistics", Json::Arr(segments)),
            ])
        }),
    ];
    for (source, query) in queries {
        out.push(run(source, phase, |p| {
            if adapters.is_empty() {
                return Err(Error::Unsupported {
                    api: "D3DKMTEnumAdapters2",
                    what: "no adapter",
                });
            }
            let mut items = Vec::new();
            for (i, a) in &hw {
                let mut fields = vec![("adapter".to_owned(), Json::from(*i))];
                match p.time(|| query(a)) {
                    Ok(f) => fields.extend(f.into_iter().map(|(k, v)| (k.to_owned(), v))),
                    Err(e) => fields.push(("error".to_owned(), p.item_error(&e))),
                }
                items.push(Json::Obj(fields));
            }
            p.fact("hardware_adapters", Json::Arr(items));
            Ok(())
        }));
    }
    out
}

// ---------------------------------------------------------------------------------------------------
// Storage

fn bus_name(bus: u32) -> &'static str {
    match bus {
        1 => "SCSI",
        3 => "ATA",
        7 => "USB",
        8 => "RAID",
        10 => "SAS",
        11 => "SATA",
        17 => "NVMe",
        _ => "other",
    }
}

pub fn storage(phase: Phase) -> Vec<ProbeResult> {
    let mut disks: Vec<(storage::Disk, Option<u32>)> = Vec::new();
    let mut out = vec![run("storage.open_zero_access", phase, |p| {
        let mut missing = 0u32;
        for i in 0..32 {
            match p.time(|| storage::Disk::open(i)) {
                Ok(d) => disks.push((d, None)),
                // ERROR_FILE_NOT_FOUND / ERROR_PATH_NOT_FOUND: no such drive number.
                Err(e) if matches!(e.code(), Some((perfy_win::CodeKind::Win32, 2 | 3))) => {
                    missing += 1
                }
                Err(e) => {
                    p.item_error(&e);
                }
            }
        }
        p.fact("opened", disks.len());
        p.fact("absent_numbers", missing);
        Ok(())
    })];
    // Bus types first: they decide which health queries apply.
    out.push(run("storage.device_descriptor", phase, |p| {
        let mut items = Vec::new();
        for (d, bus) in &mut disks {
            match p.time(|| d.device_descriptor()) {
                Ok(desc) => {
                    *bus = Some(desc.bus_type);
                    items.push(obj([
                        ("disk", d.index.into()),
                        ("bus", bus_name(desc.bus_type).into()),
                        ("vendor", desc.vendor.into()),
                        ("product", desc.product.into()),
                        ("revision", desc.revision.into()),
                        ("removable", desc.removable.into()),
                    ]));
                }
                Err(e) => {
                    let ej = p.item_error(&e);
                    items.push(obj([("disk", d.index.into()), ("error", ej)]));
                }
            }
        }
        p.fact("disks", Json::Arr(items));
        Ok(())
    }));
    type Q = fn(&storage::Disk) -> Result<Vec<(&'static str, Json)>, Error>;
    // (source, applies to bus types (empty = all), skip when spun down, query)
    let queries: &[(&str, &[u32], bool, Q)] = &[
        ("storage.device_number", &[], false, |d| {
            let n = d.device_number()?;
            Ok(vec![
                ("device_type", n.device_type.into()),
                ("number", n.number.into()),
            ])
        }),
        ("storage.seek_penalty", &[], false, |d| {
            Ok(vec![("incurs_seek_penalty", d.seek_penalty()?.into())])
        }),
        ("storage.power_state", &[], false, |d| {
            Ok(vec![("powered_on", d.powered_on()?.into())])
        }),
        ("storage.temperature_device", &[], true, |d| {
            temperatures(d.temperatures(false)?)
        }),
        ("storage.temperature_adapter", &[], true, |d| {
            temperatures(d.temperatures(true)?)
        }),
        ("storage.nvme_health_log", &[17], false, |d| {
            let h = d.nvme_health()?;
            let k = |kelvin: u16| (kelvin != 0).then(|| f64::from(kelvin) - 273.15);
            Ok(vec![
                ("critical_warning", hex32(h.critical_warning.into())),
                ("composite_c", k(h.composite_kelvin).into()),
                (
                    "sensors_c",
                    Json::Arr(
                        h.sensors_kelvin
                            .iter()
                            .filter_map(|&s| k(s))
                            .map(Json::from)
                            .collect(),
                    ),
                ),
                ("available_spare_pct", h.available_spare.into()),
                ("percentage_used", h.percentage_used.into()),
                (
                    "data_written_tb",
                    (h.data_units_written as f64 * 512_000.0 / 1e12).into(),
                ),
                ("power_on_hours", h.power_on_hours.into()),
                ("unsafe_shutdowns", h.unsafe_shutdowns.into()),
                ("media_errors", h.media_errors.into()),
                (
                    "thermal_transitions",
                    Json::from(h.thermal_transitions.to_vec()),
                ),
                ("thermal_seconds", Json::from(h.thermal_seconds.to_vec())),
                ("warning_temp_minutes", h.warning_temp_minutes.into()),
            ])
        }),
        ("storage.ata_device_statistics", &[3, 11], true, |d| {
            let s = d.ata_statistics()?;
            Ok(vec![
                ("power_on_hours", s.power_on_hours.into()),
                ("power_on_resets", s.power_on_resets.into()),
                ("sectors_written", s.sectors_written.into()),
                ("sectors_read", s.sectors_read.into()),
                ("current_c", s.current_celsius.map(i32::from).into()),
                ("highest_c", s.highest_celsius.map(i32::from).into()),
            ])
        }),
        ("storage.predict_failure", &[3, 11], true, |d| {
            let f = d.predict_failure()?;
            let attrs: Vec<Json> = f
                .attributes
                .iter()
                .filter(|a| matches!(a.id, 5 | 9 | 12 | 194 | 197 | 198 | 199))
                .map(|a| {
                    obj([
                        ("id", a.id.into()),
                        ("current", a.current.into()),
                        ("raw", a.raw.into()),
                    ])
                })
                .collect();
            Ok(vec![
                ("predict_failure", f.predict_failure.into()),
                ("attributes_read", f.attributes.len().into()),
                ("attributes", Json::Arr(attrs)),
            ])
        }),
    ];
    for (source, buses, skip_when_off, query) in queries {
        out.push(run(source, phase, |p| {
            let mut items = Vec::new();
            for (d, bus) in &disks {
                let applies = buses.is_empty() || bus.is_some_and(|b| buses.contains(&b));
                if !applies {
                    continue;
                }
                let mut fields = vec![
                    ("disk".to_owned(), Json::from(d.index)),
                    ("bus".to_owned(), Json::from(bus.map(bus_name))),
                ];
                if *skip_when_off && matches!(d.powered_on(), Ok(false)) {
                    fields.push(("skipped".to_owned(), "powered_down".into()));
                } else {
                    match p.time(|| query(d)) {
                        Ok(f) => fields.extend(f.into_iter().map(|(k, v)| (k.to_owned(), v))),
                        Err(e) => fields.push(("error".to_owned(), p.item_error(&e))),
                    }
                }
                items.push(Json::Obj(fields));
            }
            if items.is_empty() {
                return Err(Error::Unsupported {
                    api: "IOCTL_STORAGE_QUERY_PROPERTY",
                    what: "no disk of the required bus type",
                });
            }
            p.fact("disks", Json::Arr(items));
            Ok(())
        }));
    }
    out
}

fn temperatures(t: storage::Temperatures) -> Result<Vec<(&'static str, Json)>, Error> {
    Ok(vec![
        ("critical_c", i32::from(t.critical).into()),
        ("warning_c", i32::from(t.warning).into()),
        (
            "sensors_c",
            Json::Arr(
                t.sensors
                    .iter()
                    .map(|s| Json::from(i32::from(s.celsius)))
                    .collect(),
            ),
        ),
    ])
}

// ---------------------------------------------------------------------------------------------------
// Network

fn if_type_name(t: u32) -> &'static str {
    match t {
        6 => "ethernet",
        24 => "loopback",
        71 => "wifi",
        131 => "tunnel",
        _ => "other",
    }
}

pub fn network(phase: Phase) -> Vec<ProbeResult> {
    let mut hw = Vec::new();
    let mut out = vec![run("net.if_table2", phase, |p| {
        let all = p.time(net::interfaces)?;
        let mut by_type: BTreeMap<String, usize> = BTreeMap::new();
        for i in &all {
            *by_type
                .entry(if_type_name(i.if_type).to_owned())
                .or_default() += 1;
        }
        hw = all.iter().filter(|i| i.hardware).copied().collect();
        p.fact("rows", all.len());
        p.fact("hardware_interfaces", hw.len());
        p.fact(
            "hardware_up",
            hw.iter().filter(|i| i.oper_status == 1).count(),
        );
        p.fact(
            "rows_by_type",
            Json::Obj(by_type.into_iter().map(|(k, v)| (k, v.into())).collect()),
        );
        Ok(())
    })];
    out.push(run("net.if_entry2", phase, |p| {
        let mut items = Vec::new();
        for (n, i) in hw.iter().enumerate() {
            match p.time(|| net::interface(i.luid)) {
                Ok(e) => items.push(obj([
                    ("interface", n.into()),
                    ("type", if_type_name(e.if_type).into()),
                    ("oper_status", e.oper_status.into()),
                    (
                        "receive_link_mbit_s",
                        (e.receive_link_speed as f64 / 1e6).into(),
                    ),
                    (
                        "transmit_link_mbit_s",
                        (e.transmit_link_speed as f64 / 1e6).into(),
                    ),
                    ("in_octets_nonzero", (e.in_octets > 0).into()),
                    ("in_errors", e.in_errors.into()),
                    ("out_errors", e.out_errors.into()),
                ])),
                Err(e) => {
                    let ej = p.item_error(&e);
                    items.push(obj([("interface", n.into()), ("error", ej)]));
                }
            }
        }
        p.fact(
            "mean_us_per_call",
            p.elapsed.as_secs_f64() * 1e6 / hw.len().max(1) as f64,
        );
        p.fact("interfaces", Json::Arr(items));
        Ok(())
    }));
    out.push(run("net.tcp_statistics", phase, |p| {
        for (name, family) in [("ipv4", net::AF_INET), ("ipv6", net::AF_INET6)] {
            let s = p.time(|| net::tcp_statistics(family))?;
            p.fact(
                name,
                obj([
                    ("retransmitted_segments", s.retransmitted_segments.into()),
                    ("out_segments", s.out_segments.into()),
                    ("in_segments", s.in_segments.into()),
                    ("in_errors", s.in_errors.into()),
                ]),
            );
        }
        Ok(())
    }));
    out
}

pub fn wifi(phase: Phase) -> Vec<ProbeResult> {
    let mut client = None;
    let mut ifaces = Vec::new();
    let mut out = vec![run("wlan.open", phase, |p| {
        let c = p.time(wlan::Client::open)?;
        ifaces = p.time(|| c.interfaces())?;
        p.fact("interfaces", ifaces.len());
        p.fact(
            "states",
            Json::from(ifaces.iter().map(|i| i.state).collect::<Vec<_>>()),
        );
        client = Some(c);
        Ok(())
    })];
    type Q = fn(&wlan::Client, &wlan::Guid) -> Result<Json, Error>;
    let queries: &[(&str, Q)] = &[
        ("wlan.rssi", |c, g| {
            c.rssi(g).map(|v| obj([("rssi_dbm", v.into())]))
        }),
        ("wlan.channel_number", |c, g| {
            c.channel_number(g).map(|v| obj([("channel", v.into())]))
        }),
        ("wlan.interface_state", |c, g| {
            c.interface_state(g).map(|v| obj([("state", v.into())]))
        }),
    ];
    for (source, query) in queries {
        out.push(run(source, phase, |p| {
            let Some(c) = &client else {
                return Err(Error::Unsupported {
                    api: "WlanOpenHandle",
                    what: "no WLAN client",
                });
            };
            if ifaces.is_empty() {
                return Err(Error::Unsupported {
                    api: "WlanEnumInterfaces",
                    what: "no WLAN interface",
                });
            }
            let mut items = Vec::new();
            for (n, i) in ifaces.iter().enumerate() {
                match p.time(|| query(c, &i.guid)) {
                    Ok(v) => items.push(obj([("interface", n.into()), ("value", v)])),
                    Err(e) => {
                        let ej = p.item_error(&e);
                        items.push(obj([("interface", n.into()), ("error", ej)]));
                    }
                }
            }
            p.fact("interfaces", Json::Arr(items));
            Ok(())
        }));
    }
    out
}

// ---------------------------------------------------------------------------------------------------
// Inventory

pub fn smbios(phase: Phase) -> ProbeResult {
    run("smbios", phase, |p| {
        let t = p.time(smbios::table)?;
        p.fact("version", format!("{}.{}", t.major, t.minor));
        let mut counts: BTreeMap<u8, usize> = BTreeMap::new();
        for s in &t.structures {
            *counts.entry(s.kind).or_default() += 1;
        }
        p.fact(
            "structures_by_type",
            Json::Obj(
                counts
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v.into()))
                    .collect(),
            ),
        );
        let text = |s: &smbios::Structure, off| Json::from(s.string(off).map(str::to_owned));
        if let Some(b) = t.of_kind(0).next() {
            p.fact(
                "bios",
                obj([
                    ("vendor", text(b, 4)),
                    ("version", text(b, 5)),
                    ("release_date", text(b, 8)),
                ]),
            );
        }
        if let Some(b) = t.of_kind(2).next() {
            p.fact(
                "baseboard",
                obj([("manufacturer", text(b, 4)), ("product", text(b, 5))]),
            );
        }
        if let Some(c) = t.of_kind(4).next() {
            p.fact(
                "processor",
                obj([
                    ("socket", text(c, 4)),
                    ("manufacturer", text(c, 7)),
                    ("version", text(c, 0x10)),
                    ("max_speed_mhz", c.word(0x14).into()),
                    ("current_speed_mhz", c.word(0x16).into()),
                    ("cores", c.byte(0x23).into()),
                    ("threads", c.byte(0x25).into()),
                ]),
            );
        }
        if let Some(a) = t.of_kind(16).next() {
            p.fact("memory_array_devices", a.word(0x0D));
        }
        let dimms: Vec<Json> = t
            .of_kind(17)
            .filter(|d| d.word(0x0C).is_some_and(|s| s != 0 && s != 0xFFFF))
            .map(|d| {
                let size = d.word(0x0C).unwrap_or(0);
                // Bit 15 set: size in KiB; 0x7FFF: extended size (MiB) at 0x1C.
                let mib = if size == 0x7FFF {
                    d.dword(0x1C).map(|x| x & 0x7FFF_FFFF)
                } else if size & 0x8000 != 0 {
                    Some(u32::from(size & 0x7FFF) / 1024)
                } else {
                    Some(u32::from(size))
                };
                obj([
                    ("size_mib", mib.into()),
                    ("speed_mt_s", d.word(0x15).into()),
                    ("configured_speed_mt_s", d.word(0x20).into()),
                    ("manufacturer", text(d, 0x17)),
                    ("part_number", text(d, 0x1A)),
                    (
                        "manufacturer_id",
                        d.word(0x2C).map(|v| hex32(v.into())).unwrap_or(Json::Null),
                    ),
                ])
            })
            .collect();
        p.fact("memory_devices_populated", dimms.len());
        p.fact("memory_devices", Json::Arr(dimms));
        Ok(())
    })
}

pub fn pci_links(phase: Phase) -> ProbeResult {
    run("pci.link_properties", phase, |p| {
        let ids = p.time(|| pci::device_ids("PCI"))?;
        let mut endpoints = Vec::new();
        for id in &ids {
            let node = match p.time(|| pci::locate(id)) {
                Ok(n) => n,
                Err(e) => {
                    p.item_error(&e);
                    continue;
                }
            };
            match p.time(|| pci::link(node)) {
                Ok(l) if l.is_reported() => {
                    let vd = pci::parse_ven_dev(id);
                    endpoints.push(obj([
                        (
                            "vendor",
                            vd.map(|v| hex32(v.0.into())).unwrap_or(Json::Null),
                        ),
                        (
                            "device",
                            vd.map(|v| hex32(v.1.into())).unwrap_or(Json::Null),
                        ),
                        ("current_speed_gen", l.current_speed.into()),
                        ("current_width", l.current_width.into()),
                        ("max_speed_gen", l.max_speed.into()),
                        ("max_width", l.max_width.into()),
                    ]));
                }
                Ok(_) => {}
                Err(e) => {
                    p.item_error(&e);
                }
            }
        }
        p.fact("pci_devices", ids.len());
        p.fact("with_link_properties", endpoints.len());
        p.fact("endpoints", Json::Arr(endpoints));
        Ok(())
    })
}

pub fn power_mode(phase: Phase) -> ProbeResult {
    run("power.effective_power_mode", phase, |p| {
        let mode = p.time(|| power::effective_power_mode(Duration::from_secs(5)))?;
        p.fact("mode", mode);
        p.fact("name", power::mode_name(mode));
        Ok(())
    })
}

/// The power source, the battery state and the power capabilities from the power manager, and each battery
/// interface's static information (LAP-07): the first evidence from a laptop and from the service account. Battery
/// names, makers, serial numbers, unique IDs and manufacture dates are never read.
pub fn power_and_battery(phase: Phase) -> Vec<ProbeResult> {
    vec![
        run("power.system_status", phase, |p| {
            let s = p.time(power::system_status)?;
            p.fact("ac_line", s.ac_line);
            p.fact("battery_flag", s.battery_flag);
            p.fact("life_percent", s.life_percent);
            p.fact("saver", s.saver);
            p.fact("ac", s.ac());
            p.fact("no_system_battery", s.no_system_battery());
            Ok(())
        }),
        run("power.battery_state", phase, |p| {
            let s = p.time(battery::battery_state)?;
            p.fact("ac_on_line", s.ac_on_line);
            p.fact("present", s.present);
            p.fact("charging", s.charging);
            p.fact("discharging", s.discharging);
            p.fact("remaining_mwh", s.remaining_mwh());
            p.fact("max_mwh", s.max_mwh());
            p.fact("rate_mw", s.rate_mw());
            p.fact("estimated_s", s.estimated_s());
            Ok(())
        }),
        run("power.capabilities", phase, |p| {
            let c = p.time(battery::capabilities)?;
            p.fact("lid", c.lid);
            p.fact("s3", c.s3);
            p.fact("modern_standby", c.modern_standby);
            p.fact("batteries_present", c.batteries_present);
            p.fact("short_term", c.short_term);
            p.fact("ups_present", c.ups_present);
            Ok(())
        }),
        run("battery.interfaces", phase, |p| {
            let paths = p.time(battery::interface_paths)?;
            p.fact("count", paths.len());
            let mut list = Vec::new();
            for (i, path) in paths.iter().enumerate() {
                let item = match p.time(|| battery::Battery::open(path)) {
                    Err(e) => {
                        let ej = p.item_error(&e);
                        obj([("index", i.into()), ("opened", false.into()), ("error", ej)])
                    }
                    Ok(None) => obj([
                        ("index", i.into()),
                        ("opened", true.into()),
                        ("tag", false.into()),
                    ]),
                    Ok(Some(b)) => match p.time(|| b.information()) {
                        Err(e) => {
                            let ej = p.item_error(&e);
                            obj([
                                ("index", i.into()),
                                ("opened", true.into()),
                                ("tag", true.into()),
                                ("error", ej),
                            ])
                        }
                        Ok(info) => battery_json(i, &info),
                    },
                };
                list.push(item);
            }
            p.fact("batteries", Json::Arr(list));
            Ok(())
        }),
    ]
}

/// One battery's static information, without its strings.
fn battery_json(index: usize, info: &battery::Info) -> Json {
    let kind = match (info.system(), info.short_term()) {
        (_, true) => "ups",
        (true, false) => "system",
        (false, false) => "other",
    };
    let units = if info.relative() { "relative" } else { "mWh" };
    obj([
        ("index", index.into()),
        ("opened", true.into()),
        ("tag", true.into()),
        ("capabilities", hex32(info.capabilities)),
        ("kind", kind.into()),
        ("units", units.into()),
        ("rechargeable", info.rechargeable().into()),
        ("chemistry", info.chemistry_text().into()),
        ("design", info.designed_capacity().into()),
        ("full", info.full_capacity().into()),
        ("cycles", info.cycle_count().into()),
    ])
}

/// Applies the collector's mitigation set to this process, one result per policy.
pub fn apply_mitigations() -> Vec<ProbeResult> {
    process::COLLECTOR_MITIGATIONS
        .iter()
        .map(|m| {
            run(&format!("mitigation.{}", m.name()), Phase::Mitigated, |p| {
                p.time(|| process::apply(*m))?;
                let flags = p.time(|| process::current_flags(*m))?;
                p.fact("requested_flags", hex32(m.flags()));
                p.fact("read_back_flags", hex32(flags));
                if flags & m.flags() != m.flags() {
                    return Err(Error::Malformed {
                        api: "GetProcessMitigationPolicy",
                        what: "the policy did not read back as set",
                    });
                }
                Ok(())
            })
        })
        .collect()
}

/// Every source once, in a fixed order; `provider_free` as in [`pdh_sets`].
pub fn all_sources(phase: Phase, interval: Duration, provider_free: bool) -> Vec<ProbeResult> {
    let mut out = vec![os_version(phase), token(phase)];
    out.extend(pdh_sets(phase, interval, provider_free));
    out.push(ntqsi_class2(phase, Duration::from_millis(200)));
    out.extend(ntqsi_processes(phase));
    out.push(ntqsi_class80(phase));
    out.push(cpu_topology(phase));
    out.push(cpu_sets(phase));
    out.push(energy_meters(phase, Duration::from_millis(500)));
    out.extend(d3dkmt(phase));
    out.extend(storage(phase));
    out.extend(network(phase));
    out.extend(wifi(phase));
    out.push(smbios(phase));
    out.push(pci_links(phase));
    out.push(power_mode(phase));
    out.extend(power_and_battery(phase));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_tracks_min_max_and_ignores_non_finite() {
        let mut r = Range::default();
        for v in [3.0, -1.0, f64::NAN, 7.5] {
            r.add(v);
        }
        assert_eq!((r.min, r.max, r.count), (-1.0, 7.5, 3));
    }

    #[test]
    fn a_panicking_probe_becomes_a_failed_result() {
        let r = run("test.panic", Phase::Baseline, |_| panic!("boom"));
        assert!(!r.ok);
        assert_eq!(r.error.as_ref().map(Error::class), Some("malformed"));
    }

    #[test]
    fn an_item_failure_fails_the_probe_but_keeps_its_facts() {
        let r = run("test.items", Phase::Baseline, |p| {
            let e = Error::win32("X", 5);
            let ej = p.item_error(&e);
            p.fact("items", Json::Arr(vec![ej]));
            Ok(())
        });
        assert!(!r.ok);
        assert!(r.error.as_ref().is_some_and(Error::is_access_denied));
        assert_eq!(r.facts.len(), 1);
    }

    #[test]
    fn results_carry_the_section_13_fields() {
        let r = run("test.fields", Phase::Mitigated, |p| {
            p.fact("x", 1u32);
            Err(Error::nt("NtX", 0xC000_0022_u32.cast_signed()))
        });
        let Json::Obj(pairs) = r.to_json() else {
            panic!("object expected")
        };
        let keys: Vec<&str> = pairs.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            keys,
            ["source", "phase", "ok", "error", "duration_ms", "facts"]
        );
        let text = crate::json::to_string(&r.to_json(), &crate::redact::Redactor::new(&[]));
        assert!(text.contains("\"code\": \"0xC0000022\""), "{text}");
        assert!(text.contains("\"phase\": \"mitigated\""));
    }

    /// PG-02: the `layout_check` fact names the outcome of the layout self-check: `passed`, the first check that
    /// failed by its stable name, or why no snapshot was read.
    #[test]
    fn the_layout_check_fact_names_the_outcome() {
        assert_eq!(
            layout_check_fact(Ok(nt::LayoutCheck::Passed { processes: 200 })),
            "passed"
        );
        assert_eq!(
            layout_check_fact(Ok(nt::LayoutCheck::Failed(nt::LayoutItem::ThreadsOwned))),
            "failed: threads-owned"
        );
        let refused = layout_check_fact(Err(Error::win32("NtQuerySystemInformation", 5)));
        assert!(refused.starts_with("not read: "), "{refused}");
    }

    /// PG-02: on this build (in the allow-list) the probe's `os.version` result says the layout check passed, beside
    /// `layout_allowed`.
    #[test]
    fn os_the_layout_check_fact_passes_on_this_build() {
        let r = os_version(Phase::Baseline);
        assert!(r.ok, "{:?}", r.error);
        let fact = |k: &str| {
            r.facts
                .iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.clone())
        };
        assert_eq!(fact("layout_allowed"), Some(Json::Bool(true)));
        assert_eq!(fact("layout_check"), Some(Json::Str("passed".to_owned())));
    }

    #[test]
    fn counter_names_are_the_last_path_part() {
        assert_eq!(counter_name("\\Memory\\Available Bytes"), "Available Bytes");
        assert_eq!(
            counter_name("\\PhysicalDisk(*)\\Avg. Disk sec/Read"),
            "Avg. Disk sec/Read"
        );
    }
}
