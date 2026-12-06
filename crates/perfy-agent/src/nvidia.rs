//! The agent's NVIDIA GPU source: NVML (CP.1, sensors.md §5.7), through `perfy_gpu_nvidia::monitor`.
//!
//! - Opened when the collector's settings allow the GPU source (`Configure.gpu`, from `[vendors] adlx`; one switch
//!   for both vendors until `Configure` gains its own): `nvml.dll` by full path (System32, then NVSMI), signer and
//!   version range (C-D4), module audits, `nvmlInit_v2`. A refusal or a missing library is reported as the source
//!   status with its `ReasonCode` and retried after [`RETRY_REFUSED`]; a failed read reopens after [`RETRY_FAILED`].
//! - Declaration: each GPU whose PCI location matches one PnP instance id, with the [`AgentMetric`]s of source
//!   `nvml` its fields answered at open, and the others with the NVML code's reason. A GPU without an instance id
//!   is only logged.
//! - Reads: every `Configure.gpu_interval_ms`, only the declared, supported fields of the declared GPUs (R26-F07;
//!   the other fields and GPUs are read again only when the session reopens), in SI units, sent with the QPC time
//!   of the read. When a PCIe throughput call takes more than [`SLOW_PCIE_CALL`] (NVML documents a 20 ms counter
//!   window), PCIe throughput is read every [`SLOW_PCIE_EVERY`] only.
//! - Module audit while open every [`AUDIT_EVERY`]; a resume reopens the session. After a foreign-module refusal
//!   whose module came with NVML and stays loaded once NVML is unloaded (`monitor::settle`, R26-F02, R26b-F02),
//!   NVML is not opened again while that module stays; it is re-checked at each retry tick.
//!
//! [`crate::gpus::GpuSources`] merges this source's declaration, values and status with the AMD source's.

use crate::gpu::{AUDIT_EVERY, RETRY_FAILED, RETRY_REFUSED};
use crate::link::Source;
use perfy_gpu_nvidia::codes;
use perfy_gpu_nvidia::monitor::{GpuFacts, GpuRead, Monitor, Options, Plan};
use perfy_gpu_nvidia::units::Field;
use perfy_model::log::Logger;
use perfy_model::status::{ReasonCode, SourceStatus};
use perfy_wire::agent::{
    AgentMessage, AgentMetric, Configure, GpuDecl, GpuInstance, GpuValue, Samples, Unsupported,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Each [`AgentMetric`] of source `nvml` with the NVML field it carries (values already in SI units).
pub const MAP: [(AgentMetric, Field); 16] = [
    (AgentMetric::NvmlUsage, Field::GpuUtilization),
    (AgentMetric::NvmlMemoryActivity, Field::MemoryUtilization),
    (AgentMetric::NvmlClock, Field::GraphicsClock),
    (AgentMetric::NvmlMemoryClock, Field::MemoryClock),
    (AgentMetric::NvmlTemperature, Field::Temperature),
    (AgentMetric::NvmlBoardPower, Field::Power),
    (AgentMetric::NvmlFanDuty, Field::FanDuty),
    (AgentMetric::NvmlVramUsed, Field::MemoryUsed),
    (AgentMetric::NvmlPerformanceState, Field::PerformanceState),
    (AgentMetric::NvmlClockEventReasons, Field::ClockEventReasons),
    (AgentMetric::NvmlPcieTx, Field::PcieTx),
    (AgentMetric::NvmlPcieRx, Field::PcieRx),
    (AgentMetric::NvmlPcieGeneration, Field::PcieGeneration),
    (AgentMetric::NvmlPcieWidth, Field::PcieWidth),
    // Item 411 (G-12): the link the card and the system allow.
    (AgentMetric::NvmlPcieGenerationMax, Field::PcieGenerationMax),
    (AgentMetric::NvmlPcieWidthMax, Field::PcieWidthMax),
];

/// The metric of `field`, if one carries it (the total memory and the energy counter are logged only).
pub fn metric_of(field: Field) -> Option<AgentMetric> {
    MAP.iter().find(|(_, f)| *f == field).map(|(m, _)| *m)
}

/// The declaration of the GPUs and, per NVML device index, its position in it (`None`: not declared).
pub fn declare(gpus: &[GpuFacts]) -> (Vec<GpuDecl>, Vec<Option<u8>>) {
    let mut decls: Vec<GpuDecl> = Vec::new();
    let mut slots = Vec::with_capacity(gpus.len());
    for g in gpus {
        let instance = match g.pnp.as_deref().map(GpuInstance::new) {
            Some(Ok(i))
                if decls.len() < perfy_wire::agent::MAX_GPUS
                    && decls.iter().all(|d| d.instance != i) =>
            {
                i
            }
            _ => {
                slots.push(None);
                continue;
            }
        };
        let (mut supported, mut unsupported) = (Vec::new(), Vec::new());
        for &(metric, field) in &MAP {
            match g.support.iter().find(|(f, _)| *f == field).map(|(_, s)| *s) {
                Some(Ok(())) => supported.push(metric),
                Some(Err(code)) => unsupported.push(Unsupported {
                    metric,
                    reason: codes::reason(code),
                }),
                None => unsupported.push(Unsupported {
                    metric,
                    reason: ReasonCode::NotSupported,
                }),
            }
        }
        supported.sort_by_key(|m| m.code());
        unsupported.sort_by_key(|u| u.metric.code());
        slots.push(u8::try_from(decls.len()).ok());
        decls.push(GpuDecl {
            instance,
            supported,
            unsupported,
        });
    }
    (decls, slots)
}

/// The values of one read for the declared GPUs and their supported metrics: every finite value, inside the
/// metric's physical range or not (DEC-125: the collector judges plausibility and stores an implausible value
/// flagged).
pub fn values(sample: &[GpuRead], slots: &[Option<u8>], decls: &[GpuDecl]) -> Vec<GpuValue> {
    let mut out = Vec::new();
    for read in sample {
        let Some(Some(gpu)) = usize::try_from(read.index).ok().and_then(|i| slots.get(i)) else {
            continue;
        };
        let Some(decl) = decls.get(usize::from(*gpu)) else {
            continue;
        };
        for &(field, value) in &read.values {
            if let Some(metric) = metric_of(field)
                && decl.supported.contains(&metric)
                && value.is_finite()
            {
                out.push(GpuValue {
                    gpu: *gpu,
                    metric,
                    value,
                });
            }
        }
    }
    out
}

/// A PCIe throughput call slower than this waits for its counter window: PCIe is then read less often.
pub const SLOW_PCIE_CALL: Duration = Duration::from_millis(10);
/// How often PCIe throughput is read when its call is slow.
pub const SLOW_PCIE_EVERY: Duration = Duration::from_secs(5);

/// The read plan of a declaration: per declared GPU (NVML index), the fields of its supported metrics; without
/// the PCIe throughput fields unless `pcie` (R26-F07).
pub fn plan(slots: &[Option<u8>], decls: &[GpuDecl], pcie: bool) -> Plan {
    slots
        .iter()
        .enumerate()
        .filter_map(|(index, slot)| {
            let decl = decls.get(usize::from((*slot)?))?;
            let fields: Vec<Field> = MAP
                .iter()
                .filter(|(m, f)| {
                    decl.supported.contains(m)
                        && (pcie || !matches!(f, Field::PcieTx | Field::PcieRx))
                })
                .map(|(_, f)| *f)
                .collect();
            Some((u32::try_from(index).ok()?, fields))
        })
        .filter(|(_, fields)| !fields.is_empty())
        .collect()
}

/// The wait before the next PCIe throughput read after a call that took `call`: none when it is fast (every read),
/// [`SLOW_PCIE_EVERY`] when it waits for its counter window.
pub fn pcie_wait(call: Option<Duration>) -> Duration {
    match call {
        Some(c) if c > SLOW_PCIE_CALL => SLOW_PCIE_EVERY,
        _ => Duration::ZERO,
    }
}

struct Open {
    monitor: Monitor,
    decls: Vec<GpuDecl>,
    slots: Vec<Option<u8>>,
    /// When PCIe throughput is read next.
    next_pcie: Instant,
}

/// An NVML block that survives a rebuild of the source (AGENTS.md §15: the agent builds a source again after a
/// panic, `crate::contain`): the foreign module's path and the status reported with it. The dropped source
/// leaves its block here and the next one starts from it, so NVML is not opened again while that module stays.
pub type Block = Arc<std::sync::Mutex<Option<(String, SourceStatus)>>>;

/// The NVIDIA GPU source.
pub struct NvidiaSource {
    opts: Options,
    resumed: Arc<AtomicBool>,
    log: Arc<Logger>,
    enabled: bool,
    interval: Duration,
    open: Option<Open>,
    status: SourceStatus,
    sent_status: Option<SourceStatus>,
    declared: bool,
    /// The last declaration sent on this connection names GPUs. A session dropped without [`Self::close`] (a
    /// failed read, a GPU-list change, a resume) leaves that declaration in force until the reopen; when the
    /// reopen is refused, `close` must still withdraw it (item 447: the collector kept describing the GPUs'
    /// series as supported and wrote them stale every second while the source was Unavailable).
    gpus_declared: bool,
    next_open: Instant,
    next_read: Instant,
    next_audit: Instant,
    /// A foreign module that came with NVML stayed loaded after NVML was unloaded: NVML is not opened again while
    /// it stays (R26-F02, R26b-F02).
    blocked: Option<String>,
    /// Where `blocked` is kept across a rebuild ([`NvidiaSource::with_block`]).
    carry: Option<Block>,
}

impl NvidiaSource {
    /// A source reading NVML with `opts`; `resumed` is set after a resume.
    pub fn new(opts: Options, resumed: Arc<AtomicBool>, log: Arc<Logger>) -> NvidiaSource {
        let now = Instant::now();
        NvidiaSource {
            opts,
            resumed,
            log,
            enabled: false,
            interval: Duration::from_millis(1000),
            open: None,
            status: SourceStatus::Disabled {
                reason: ReasonCode::DisabledByConfig,
            },
            sent_status: None,
            declared: false,
            gpus_declared: false,
            next_open: now,
            next_read: now,
            next_audit: now + AUDIT_EVERY,
            blocked: None,
            carry: None,
        }
    }

    /// [`NvidiaSource::new`] that starts from the block `carry` holds (left there by the source this one
    /// replaces) and leaves its own block there when it drops.
    pub fn with_block(
        opts: Options,
        resumed: Arc<AtomicBool>,
        log: Arc<Logger>,
        carry: Block,
    ) -> NvidiaSource {
        let mut source = NvidiaSource::new(opts, resumed, log);
        let kept = carry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some((path, status)) = kept {
            source.blocked = Some(path);
            source.status = status;
        }
        source.carry = Some(carry);
        source
    }

    /// Records a refusal: its status, and no further open when retrying cannot help.
    fn refused(&mut self, u: perfy_gpu_nvidia::monitor::Unavailable, now: Instant) {
        if !u.retry
            && let Some(path) = &u.foreign
        {
            self.log.error(
                "nvml",
                &format!(
                    "{} came with NVML and stays in the process: NVML is not opened again while it stays",
                    perfy_gpu_nvidia::monitor::redact_profile(path)
                ),
            );
            self.blocked = Some(path.clone());
        }
        self.status = SourceStatus::Unavailable {
            reason: u.reason,
            detail: u.detail,
        };
        self.next_open = now + RETRY_REFUSED;
    }

    fn close(&mut self, out: &mut Vec<AgentMessage>) {
        if self.open.take().is_some() || self.gpus_declared || !self.declared {
            out.push(AgentMessage::Gpus(Vec::new()));
            self.declared = true;
            self.gpus_declared = false;
        }
    }

    fn try_open(&mut self, now: Instant, out: &mut Vec<AgentMessage>) {
        match Monitor::open(&self.opts) {
            Ok(monitor) => {
                let gpus = monitor.gpus();
                let version = monitor.version().map(|v| v.to_string()).unwrap_or_default();
                let driver = monitor.nvml().driver_version().unwrap_or_default();
                for g in &gpus {
                    let supported: Vec<&str> = g
                        .support
                        .iter()
                        .filter(|(_, s)| s.is_ok())
                        .map(|(f, _)| f.name())
                        .collect();
                    self.log.info(
                        "nvml",
                        &format!(
                            "GPU {} ({}): nvml.dll {version}, driver {driver}, {}; reads {}",
                            g.index,
                            g.name.as_deref().unwrap_or("unnamed"),
                            if g.pnp.is_some() {
                                "matched to its PCI device"
                            } else {
                                "no PCI device match: not declared"
                            },
                            supported.join(", ")
                        ),
                    );
                }
                let (decls, slots) = declare(&gpus);
                out.push(AgentMessage::Gpus(decls.clone()));
                self.declared = true;
                self.gpus_declared = !decls.is_empty();
                self.status = SourceStatus::Ok;
                self.next_read = now;
                self.open = Some(Open {
                    monitor,
                    decls,
                    slots,
                    next_pcie: now,
                });
            }
            Err(u) => {
                if u.reason == ReasonCode::NotPresent {
                    self.log.info("nvml", &format!("NVML is not present: {u}"));
                } else {
                    self.log
                        .warn("nvml", &format!("NVML is not available: {u}"));
                }
                self.refused(u, now);
                self.close(out);
            }
        }
    }

    fn audit_if_due(&mut self, now: Instant, out: &mut Vec<AgentMessage>) {
        let Some(open) = &self.open else { return };
        if now < self.next_audit {
            return;
        }
        self.next_audit = now + AUDIT_EVERY;
        if let Err(u) = open.monitor.audit() {
            let before_load = open.monitor.before_load().to_vec();
            self.log.error("nvml", &format!("closing NVML: {u}"));
            self.close(out);
            // NVML is unloaded now: whether the foreign module came and left with it decides the retries.
            let u = perfy_gpu_nvidia::monitor::settle(u, &before_load);
            self.refused(u, now);
        }
    }

    /// While blocked, at each retry tick: unblocks once the foreign module has left the process (R26b-F02).
    fn recheck_blocked(&mut self, now: Instant) {
        let Some(path) = &self.blocked else { return };
        if now < self.next_open {
            return;
        }
        if perfy_win::vendor::is_module_loaded(path).unwrap_or(true) {
            self.next_open = now + RETRY_REFUSED;
        } else {
            self.log.info(
                "nvml",
                "the module that blocked NVML left the process: NVML is opened again",
            );
            self.blocked = None;
        }
    }
}

impl Source for NvidiaSource {
    fn poll(&mut self, now: Instant, out: &mut Vec<AgentMessage>) {
        if self.resumed.swap(false, Ordering::SeqCst) && self.open.is_some() {
            self.log.info("nvml", "resumed: NVML is reopened");
            self.open = None;
            self.next_open = now;
        }
        if self.enabled && self.open.is_none() {
            self.recheck_blocked(now);
        }
        if !self.enabled {
            self.status = SourceStatus::Disabled {
                reason: ReasonCode::DisabledByConfig,
            };
            self.close(out);
        } else if self.open.is_none() && self.blocked.is_none() && now >= self.next_open {
            self.try_open(now, out);
            self.next_audit = now + AUDIT_EVERY;
        } else if !self.declared
            && let Some(open) = &self.open
        {
            out.push(AgentMessage::Gpus(open.decls.clone()));
            self.declared = true;
            self.gpus_declared = !open.decls.is_empty();
        }
        self.audit_if_due(now, out);
        if self.sent_status.as_ref() != Some(&self.status) {
            out.push(AgentMessage::GpuStatus(self.status.clone()));
            self.sent_status = Some(self.status.clone());
        }
        let Some(open) = &mut self.open else { return };
        if now < self.next_read {
            return;
        }
        self.next_read = (self.next_read + self.interval).max(now);
        let pcie = now >= open.next_pcie;
        match open.monitor.sample(&plan(&open.slots, &open.decls, pcie)) {
            Ok(reads) => {
                let qpc = perfy_win::clock::qpc_now();
                if pcie {
                    open.next_pcie = now + pcie_wait(reads.pcie_call);
                }
                let values = values(&reads.gpus, &open.slots, &open.decls);
                if !values.is_empty() {
                    out.push(AgentMessage::Samples(Samples { qpc, values }));
                }
            }
            Err(code) => {
                let why = codes::text(code);
                self.log.warn(
                    "nvml",
                    &format!("the NVML read failed with {why}; reopening"),
                );
                self.open = None;
                self.status = SourceStatus::Unavailable {
                    reason: ReasonCode::Transient,
                    detail: format!("the NVML read failed with {why}"),
                };
                self.next_open = now + RETRY_FAILED;
            }
        }
    }

    fn connected(&mut self) {
        self.sent_status = None;
        self.declared = false;
        self.gpus_declared = false;
    }

    fn configure(&mut self, settings: &Configure) {
        self.enabled = settings.gpu;
        self.interval = Duration::from_millis(u64::from(settings.gpu_interval_ms));
    }

    /// Item 255: disabled, nothing until the settings change; closed, the next open or the next check of a blocking
    /// module; open, the next read or module audit (PCIe throughput is read with a read). A resume is handled at the
    /// next poll, before any read.
    fn next_due(&self, _now: Instant) -> Option<Instant> {
        if !self.enabled {
            None
        } else if self.open.is_none() {
            Some(self.next_open)
        } else {
            Some(self.next_read.min(self.next_audit))
        }
    }
}

impl Drop for NvidiaSource {
    /// Leaves the block for the source that replaces this one (the NVML session itself, `open`, is dropped after
    /// this: `nvmlShutdown`, then the DLL is freed).
    fn drop(&mut self) {
        if let Some(carry) = &self.carry {
            *carry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                self.blocked.take().map(|path| (path, self.status.clone()));
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const PNP: &str = r"PCI\VEN_10DE&DEV_2786&SUBSYS_00000000&REV_A1\4&1&0&0008";

    fn facts(pnp: Option<&str>, index: u32, answered: &[Field]) -> GpuFacts {
        GpuFacts {
            index,
            name: Ok("NVIDIA GeForce RTX 4070".to_owned()),
            pci: Err(codes::NOT_SUPPORTED),
            pnp: pnp.map(str::to_owned),
            support: Field::ALL
                .iter()
                .map(|&f| {
                    let s = if answered.contains(&f) {
                        Ok(())
                    } else if f == Field::PcieTx {
                        Err(codes::NO_PERMISSION)
                    } else {
                        Err(codes::NOT_SUPPORTED)
                    };
                    (f, s)
                })
                .collect(),
        }
    }

    #[test]
    fn every_nvml_metric_maps_to_a_catalogue_row_of_source_nvml() {
        for (metric, _) in MAP {
            assert_eq!(metric.source(), "nvml");
            assert!(
                perfy_model::metrics::spec(metric.metric(), "nvml").is_some(),
                "{}",
                metric.metric()
            );
        }
        let nvml = AgentMetric::ALL
            .iter()
            .filter(|m| m.source() == "nvml")
            .count();
        assert_eq!(MAP.len(), nvml, "every NVML metric is carried");
        assert_eq!(metric_of(Field::Energy), None, "logged only");
    }

    #[test]
    fn the_declaration_follows_the_fields_answered_at_open() {
        let gpus = [
            facts(Some(PNP), 0, &[Field::Temperature, Field::GpuUtilization]),
            facts(None, 1, &[Field::Temperature]),
            facts(Some(r"PCI\VEN_10DE&DEV_1F82\6&2&0&0048"), 2, &[]),
        ];
        let (decls, slots) = declare(&gpus);
        assert_eq!(slots, [Some(0), None, Some(1)], "no PnP id: not declared");
        assert_eq!(
            decls[0].supported,
            [AgentMetric::NvmlUsage, AgentMetric::NvmlTemperature]
        );
        assert_eq!(decls[0].unsupported.len(), MAP.len() - 2);
        assert!(decls[0].unsupported.contains(&Unsupported {
            metric: AgentMetric::NvmlPcieTx,
            reason: ReasonCode::NeedsElevation
        }));
        assert!(decls[0].unsupported.contains(&Unsupported {
            metric: AgentMetric::NvmlBoardPower,
            reason: ReasonCode::NotSupported
        }));
        assert!(AgentMessage::Gpus(decls).to_payload().is_ok(), "canonical");
    }

    /// Declared, supported metrics with a finite value are sent, inside their physical range or not (DEC-125:
    /// the collector judges plausibility); a non-finite value is not.
    #[test]
    fn values_keep_declared_supported_finite_metrics_only() {
        let gpus = [facts(
            Some(PNP),
            3,
            &[
                Field::Temperature,
                Field::FanDuty,
                Field::GpuUtilization,
                Field::MemoryUtilization,
            ],
        )];
        let (decls, slots) = declare(&gpus);
        let mut all_slots = vec![None; 3];
        all_slots.extend(slots);
        let sample = [
            GpuRead {
                index: 3,
                values: vec![
                    (Field::Temperature, 45.0),
                    (Field::FanDuty, 2.5),
                    (Field::Power, 120.0),
                    (Field::GpuUtilization, 0.97),
                    (Field::MemoryUtilization, f64::NAN),
                    (Field::Energy, 1e6),
                ],
            },
            GpuRead {
                index: 9,
                values: vec![(Field::Temperature, 50.0)],
            },
        ];
        assert_eq!(
            values(&sample, &all_slots, &decls),
            [
                GpuValue {
                    gpu: 0,
                    metric: AgentMetric::NvmlTemperature,
                    value: 45.0
                },
                GpuValue {
                    gpu: 0,
                    metric: AgentMetric::NvmlFanDuty,
                    value: 2.5
                },
                GpuValue {
                    gpu: 0,
                    metric: AgentMetric::NvmlUsage,
                    value: 0.97
                },
            ],
            "fan duty out of range kept, power undeclared, NaN dropped, energy not carried, index 9 unknown"
        );
    }

    /// No NVIDIA library on this machine: the source reports NotPresent and declares no GPU (hw tier).
    #[test]
    fn hw_no_nvidia_library_is_not_present() {
        let mut source = NvidiaSource::new(
            Options::for_this_process().unwrap(),
            Arc::new(AtomicBool::new(false)),
            crate::logging::logger(None),
        );
        source.configure(&Configure {
            gpu: true,
            gpu_interval_ms: 1000,
        });
        let mut out = Vec::new();
        source.poll(Instant::now(), &mut out);
        assert!(out.contains(&AgentMessage::Gpus(Vec::new())));
        assert!(out.iter().any(|m| matches!(
            m,
            AgentMessage::GpuStatus(SourceStatus::Unavailable {
                reason: ReasonCode::NotPresent,
                ..
            })
        )));
    }

    /// R26-F07: a read plans only the declared GPUs and their supported metrics' fields; PCIe throughput only when
    /// it is due.
    #[test]
    fn a_read_plans_only_declared_supported_fields() {
        let gpus = [
            facts(None, 0, &[Field::Temperature]),
            facts(
                Some(PNP),
                1,
                &[Field::Temperature, Field::PcieTx, Field::Energy],
            ),
            facts(Some(r"PCI\VEN_10DE&DEV_1F82\6&2&0&0048"), 2, &[]),
        ];
        let (decls, slots) = declare(&gpus);
        assert_eq!(
            plan(&slots, &decls, true),
            [(1, vec![Field::Temperature, Field::PcieTx])],
            "GPU 0 undeclared, GPU 2 supports nothing, energy is not carried"
        );
        assert_eq!(
            plan(&slots, &decls, false),
            [(1, vec![Field::Temperature])],
            "PCIe not due"
        );
    }

    /// R26-F07: a PCIe throughput call that waits for its counter window is spaced out to every 5 s.
    #[test]
    fn a_slow_pcie_call_is_read_every_5_s() {
        assert_eq!(pcie_wait(None), Duration::ZERO);
        assert_eq!(pcie_wait(Some(Duration::from_millis(2))), Duration::ZERO);
        assert_eq!(
            pcie_wait(Some(Duration::from_millis(21))),
            Duration::from_secs(5)
        );
    }

    /// R26b-F02: a refusal whose foreign module came with NVML and stays loaded blocks the reopen; the source re-checks
    /// at each retry tick, stays blocked while the module is in the process, and opens NVML again once it is gone.
    /// AGENTS.md §15: the agent builds a source again after a panic; an NVML block survives it, so NVML is not
    /// opened again while the foreign module stays.
    #[test]
    fn a_block_survives_a_rebuild_of_the_source() {
        let opts = || Options {
            system32: r"C:\perfy-no-such-folder".to_owned(),
            program_files: None,
            install_dir: String::new(),
        };
        let carry = Block::default();
        let mut first = NvidiaSource::with_block(
            opts(),
            Arc::new(AtomicBool::new(false)),
            crate::logging::logger(None),
            Arc::clone(&carry),
        );
        let loaded = perfy_win::vendor::loaded_modules().unwrap()[0].clone();
        let mut u = perfy_gpu_nvidia::monitor::Unavailable::new(
            ReasonCode::UnsafeDirectoryAcl,
            "module audit after nvmlInit: foreign module".to_owned(),
        );
        u.foreign = Some(loaded.clone());
        u.retry = false;
        first.refused(u, Instant::now());
        let status = first.status.clone();
        drop(first);
        let mut second = NvidiaSource::with_block(
            opts(),
            Arc::new(AtomicBool::new(false)),
            crate::logging::logger(None),
            Arc::clone(&carry),
        );
        second.configure(&Configure {
            gpu: true,
            gpu_interval_ms: 1000,
        });
        let mut out = Vec::new();
        second.poll(Instant::now() + RETRY_REFUSED, &mut out);
        assert_eq!(
            (second.blocked.as_deref(), &second.status),
            (Some(loaded.as_str()), &status),
            "still blocked, with the refusal's status; no open was tried"
        );
    }

    #[test]
    fn a_blocking_module_is_rechecked_and_the_source_reopens_once_it_left() {
        let mut source = NvidiaSource::new(
            Options {
                system32: r"C:\perfy-no-such-folder".to_owned(),
                program_files: None,
                install_dir: String::new(),
            },
            Arc::new(AtomicBool::new(false)),
            crate::logging::logger(None),
        );
        source.configure(&Configure {
            gpu: true,
            gpu_interval_ms: 1000,
        });
        let start = Instant::now();
        let loaded = perfy_win::vendor::loaded_modules().unwrap()[0].clone();
        let mut u = perfy_gpu_nvidia::monitor::Unavailable::new(
            ReasonCode::UnsafeDirectoryAcl,
            "module audit after nvmlInit: foreign module".to_owned(),
        );
        u.foreign = Some(loaded);
        u.retry = false;
        source.refused(u, start);
        let blocked = source.status.clone();
        let mut out = Vec::new();
        source.poll(start + RETRY_REFUSED, &mut out);
        assert!(source.blocked.is_some(), "the module is still loaded");
        assert_eq!(source.status, blocked, "no open was tried");
        source.blocked = Some(r"C:\perfy-no-such-folder\gone.dll".to_owned());
        out.clear();
        source.poll(start + RETRY_REFUSED * 2, &mut out);
        assert!(source.blocked.is_none(), "the module left: unblocked");
        assert!(
            matches!(
                &source.status,
                SourceStatus::Unavailable {
                    reason: ReasonCode::NotPresent,
                    ..
                }
            ),
            "NVML was opened again (no library in this folder): {:?}",
            source.status
        );
    }

    /// Item 255: a disabled source is due at no time (the settings wake it); an enabled one without NVML at its
    /// next open, and a poll before it tries nothing.
    #[test]
    fn the_source_is_due_at_its_next_open_and_never_while_disabled() {
        let mut source = NvidiaSource::new(
            Options {
                system32: r"C:\perfy-no-such-folder".to_owned(),
                program_files: None,
                install_dir: String::new(),
            },
            Arc::new(AtomicBool::new(false)),
            crate::logging::logger(None),
        );
        let t = Instant::now();
        let mut out = Vec::new();
        source.poll(t, &mut out);
        assert_eq!(source.next_due(t), None, "disabled");
        source.configure(&Configure {
            gpu: true,
            gpu_interval_ms: 1000,
        });
        let enabled = source.next_due(t).unwrap();
        assert!(enabled <= Instant::now(), "enabled: due at once");
        source.poll(t, &mut out);
        assert_eq!(source.next_due(t), Some(t + RETRY_REFUSED), "not present");
        let status = source.status.clone();
        out.clear();
        source.poll(t + RETRY_REFUSED / 2, &mut out);
        assert_eq!(
            (out, &source.status, source.next_due(t)),
            (Vec::new(), &status, Some(t + RETRY_REFUSED)),
            "an early poll tries nothing"
        );
    }

    /// Item 447: a session dropped after its GPUs were declared (a failed read, a resume) and a reopen that is
    /// refused withdraws the declaration; before, `close` sent nothing once `open` was gone.
    #[test]
    fn a_refused_reopen_after_a_dropped_session_withdraws_the_declaration() {
        let mut source = NvidiaSource::new(
            Options {
                system32: r"C:\nowhere".to_owned(),
                program_files: None,
                install_dir: String::new(),
            },
            Arc::new(AtomicBool::new(false)),
            crate::logging::logger(None),
        );
        source.configure(&Configure {
            gpu: true,
            gpu_interval_ms: 1000,
        });
        source.declared = true;
        source.gpus_declared = true;
        source.sent_status = Some(SourceStatus::Ok);
        let now = Instant::now();
        source.next_open = now;
        let mut out = Vec::new();
        source.poll(now, &mut out);
        assert!(
            out.contains(&AgentMessage::Gpus(Vec::new())),
            "the declaration is withdrawn: {out:?}"
        );
        let mut again = Vec::new();
        source.next_open = now;
        source.poll(now, &mut again);
        assert!(
            !again.contains(&AgentMessage::Gpus(Vec::new())),
            "{again:?}"
        );
    }

    #[test]
    fn a_disabled_source_says_so_and_declares_nothing() {
        let mut source = NvidiaSource::new(
            Options {
                system32: r"C:\nowhere".to_owned(),
                program_files: None,
                install_dir: String::new(),
            },
            Arc::new(AtomicBool::new(false)),
            crate::logging::logger(None),
        );
        let mut out = Vec::new();
        source.poll(Instant::now(), &mut out);
        assert_eq!(
            out,
            [
                AgentMessage::Gpus(Vec::new()),
                AgentMessage::GpuStatus(SourceStatus::Disabled {
                    reason: ReasonCode::DisabledByConfig
                })
            ]
        );
    }
}
