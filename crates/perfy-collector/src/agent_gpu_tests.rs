//! The `adlx` provider: description from the agent's declaration, freshness, status from the agent, and the
//! D3DKMT cross-check (SG3a-03).

use super::*;
use crate::agent_hub::{DEFAULT_CONFIGURE, Identity};
use perfy_wire::agent::{AgentMessage, GpuDecl, GpuInstance, GpuValue, Samples};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

const KNOWN: &str = r"PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_C0\4&1&0&0";
const FREQ: u64 = 10_000_000;

struct Fixture {
    hub: Arc<AgentHub>,
    qpc: Arc<AtomicU64>,
    reference: Arc<Mutex<Option<f64>>>,
}

fn fixture() -> Fixture {
    let qpc = Arc::new(AtomicU64::new(100 * FREQ));
    let clock = Arc::clone(&qpc);
    Fixture {
        hub: Arc::new(AgentHub::with(
            DEFAULT_CONFIGURE,
            Box::new(|| Some(1)),
            Box::new(|| vec![EntityKey::gpu(KNOWN).unwrap()]),
            Box::new(move || (clock.load(Ordering::SeqCst), FREQ)),
        )),
        qpc,
        reference: Arc::new(Mutex::new(None)),
    }
}

impl Fixture {
    fn provider(&self) -> GpuProvider {
        let reference = Arc::clone(&self.reference);
        GpuProvider::new(
            Arc::clone(&self.hub),
            SOURCE,
            Some(Box::new(move |_| *reference.lock().unwrap())),
        )
    }

    fn ctx(&self) -> TickCtx {
        TickCtx {
            tick: perfy_model::time::Timestamp::from_secs(1),
            qpc: QpcInstant(self.qpc.load(Ordering::SeqCst)),
            qpc_frequency: FREQ,
        }
    }

    /// An agent of the console session that declared the known GPU with usage and temperature.
    fn agent(&self) -> u64 {
        let id = self
            .hub
            .register(Identity {
                session: 1,
                sid: "S-1-5-21-1-2-3-1001".to_owned(),
                pid: 7,
            })
            .unwrap();
        self.hub
            .apply(
                id,
                AgentMessage::Gpus(vec![GpuDecl {
                    instance: GpuInstance::new(KNOWN).unwrap(),
                    supported: vec![AgentMetric::Usage, AgentMetric::Temperature],
                    unsupported: Vec::new(),
                }]),
            )
            .unwrap();
        id
    }

    fn read(&self, id: u64, usage: f64, temperature: f64) {
        self.hub
            .apply(
                id,
                AgentMessage::Samples(Samples {
                    qpc: self.qpc.load(Ordering::SeqCst),
                    values: vec![
                        GpuValue {
                            gpu: 0,
                            metric: AgentMetric::Usage,
                            value: usage,
                        },
                        GpuValue {
                            gpu: 0,
                            metric: AgentMetric::Temperature,
                            value: temperature,
                        },
                    ],
                }),
            )
            .unwrap();
    }

    /// An agent of the console session that declared the known GPU with `supported`.
    fn agent_with(&self, supported: Vec<AgentMetric>) -> u64 {
        let id = self
            .hub
            .register(Identity {
                session: 1,
                sid: "S-1-5-21-1-2-3-1001".to_owned(),
                pid: 7,
            })
            .unwrap();
        self.hub
            .apply(
                id,
                AgentMessage::Gpus(vec![GpuDecl {
                    instance: GpuInstance::new(KNOWN).unwrap(),
                    supported,
                    unsupported: Vec::new(),
                }]),
            )
            .unwrap();
        id
    }

    fn read_values(&self, id: u64, values: &[(AgentMetric, f64)]) {
        self.hub
            .apply(
                id,
                AgentMessage::Samples(Samples {
                    qpc: self.qpc.load(Ordering::SeqCst),
                    values: values
                        .iter()
                        .map(|&(metric, value)| GpuValue {
                            gpu: 0,
                            metric,
                            value,
                        })
                        .collect(),
                }),
            )
            .unwrap();
    }

    fn advance(&self, secs: u64) {
        self.qpc.fetch_add(secs * FREQ, Ordering::SeqCst);
    }
}

fn absent(r: Result<(), ProviderError>) -> Option<ReasonCode> {
    match r {
        Err(ProviderError::Absent { reason, .. }) => Some(reason),
        _ => None,
    }
}

#[test]
fn without_an_agent_the_source_is_absent_and_describes_nothing() {
    let f = fixture();
    let mut p = f.provider();
    assert!(p.describe().is_empty());
    assert_eq!(
        absent(p.sample(&f.ctx(), &mut FrameWriter::new())),
        Some(ReasonCode::NoAgentInSession)
    );
}

#[test]
fn the_declaration_becomes_catalogue_series_once() {
    let f = fixture();
    let mut p = f.provider();
    f.agent();
    assert!(p.description_changed());
    assert!(!p.description_changed(), "reported once");
    let descs = p.describe();
    assert_eq!(descs.len(), 2);
    assert_eq!(descs[0].key.metric.as_str(), "gpu.util");
    assert_eq!(descs[1].key.metric.as_str(), "gpu.temp");
    assert!(descs.iter().all(|d| d.key.source.as_str() == "adlx"));
    assert_eq!(descs[0].key.entity, EntityKey::gpu(KNOWN).unwrap());
}

#[test]
fn fresh_readings_are_written_and_old_ones_are_stale() {
    let f = fixture();
    let mut p = f.provider();
    let id = f.agent();
    p.description_changed();
    let mut out = FrameWriter::new();
    p.sample(&f.ctx(), &mut out).unwrap();
    assert_eq!(
        out.entries(),
        [(0, None, SampleFlags::STALE), (1, None, SampleFlags::STALE)]
    );
    f.read(id, 0.25, 40.0);
    out.clear();
    p.sample(&f.ctx(), &mut out).unwrap();
    assert_eq!(
        out.entries(),
        [
            (0, Some(0.25), SampleFlags::NONE),
            (1, Some(40.0), SampleFlags::NONE)
        ]
    );
    // Two 1 s intervals plus 0.5 s: 3 s later the reading is stale.
    f.advance(3);
    out.clear();
    p.sample(&f.ctx(), &mut out).unwrap();
    assert_eq!(out.entries()[0], (0, None, SampleFlags::STALE));
}

#[test]
fn the_agents_gpu_status_is_the_source_status() {
    let f = fixture();
    let mut p = f.provider();
    let id = f.agent();
    for (status, reason) in [
        (
            SourceStatus::Unavailable {
                reason: ReasonCode::HashNotAllowListed,
                detail: "amdadlx64.dll".to_owned(),
            },
            ReasonCode::HashNotAllowListed,
        ),
        (
            SourceStatus::Disabled {
                reason: ReasonCode::DisabledByConfig,
            },
            ReasonCode::DisabledByConfig,
        ),
        // L-1 (security review of #120): only the collector derives StopNotRecorded; from an agent it is Transient.
        (
            SourceStatus::Unavailable {
                reason: ReasonCode::StopNotRecorded,
                detail: "PawnioDisabled not written".to_owned(),
            },
            ReasonCode::Transient,
        ),
        (
            SourceStatus::Disabled {
                reason: ReasonCode::StopNotRecorded,
            },
            ReasonCode::Transient,
        ),
    ] {
        f.hub.apply(id, AgentMessage::GpuStatus(status)).unwrap();
        assert_eq!(
            absent(p.sample(&f.ctx(), &mut FrameWriter::new())),
            Some(reason)
        );
    }
    f.hub
        .apply(id, AgentMessage::GpuStatus(SourceStatus::Ok))
        .unwrap();
    assert!(p.sample(&f.ctx(), &mut FrameWriter::new()).is_ok());
}

/// SG3a-03: values of a GPU whose edge temperature stays more than 10 °C from D3DKMT's for 10 s are not used.
#[test]
fn a_gpu_that_disagrees_with_d3dkmt_is_excluded_until_it_agrees() {
    let f = fixture();
    let mut p = f.provider();
    let id = f.agent();
    p.description_changed();
    *f.reference.lock().unwrap() = Some(30.0);
    let mut out = FrameWriter::new();
    for second in 0..DISAGREE_TICKS {
        f.read(id, 0.5, 60.0);
        out.clear();
        p.sample(&f.ctx(), &mut out).unwrap();
        let expected = if second + 1 < DISAGREE_TICKS {
            (0, Some(0.5), SampleFlags::NONE)
        } else {
            (0, None, SampleFlags::SOURCE_ERROR)
        };
        assert_eq!(out.entries()[0], expected, "second {second}");
        f.advance(1);
    }
    f.read(id, 0.5, 35.0);
    out.clear();
    p.sample(&f.ctx(), &mut out).unwrap();
    assert_eq!(out.entries()[0], (0, Some(0.5), SampleFlags::NONE));
}

/// One provider per source: the `adl` provider describes only the ADL metric of the declaration.
#[test]
fn each_provider_describes_the_metrics_of_its_source() {
    let f = fixture();
    let id = f.agent();
    f.hub
        .apply(
            id,
            AgentMessage::Gpus(vec![GpuDecl {
                instance: GpuInstance::new(KNOWN).unwrap(),
                supported: vec![AgentMetric::Usage, AgentMetric::MemoryActivity],
                unsupported: Vec::new(),
            }]),
        )
        .unwrap();
    let adlx = f.provider();
    let adl = GpuProvider::new(Arc::clone(&f.hub), SOURCE_ADL, None);
    let names = |p: &GpuProvider| -> Vec<(String, String)> {
        p.describe()
            .into_iter()
            .map(|d| {
                (
                    d.key.metric.as_str().to_owned(),
                    d.key.source.as_str().to_owned(),
                )
            })
            .collect()
    };
    assert_eq!(names(&adlx), [("gpu.util".to_owned(), "adlx".to_owned())]);
    assert_eq!(
        names(&adl),
        [("gpu.util.memory".to_owned(), "adl".to_owned())]
    );
    assert_eq!(adl.source(), "adl");
}

/// SG3A-F02: an agent that leaves the edge temperature out cannot pass the cross-check. When D3DKMT has a
/// temperature for the GPU, a missing one disagrees, and after 10 s the GPU's values are not used.
#[test]
fn a_gpu_without_an_edge_temperature_is_excluded_when_d3dkmt_has_one() {
    let f = fixture();
    let mut p = f.provider();
    let id = f.agent_with(vec![AgentMetric::Usage, AgentMetric::BoardPower]);
    p.description_changed();
    *f.reference.lock().unwrap() = Some(30.0);
    let mut out = FrameWriter::new();
    for second in 0..DISAGREE_TICKS {
        f.read_values(
            id,
            &[(AgentMetric::Usage, 0.5), (AgentMetric::BoardPower, 200.0)],
        );
        out.clear();
        p.sample(&f.ctx(), &mut out).unwrap();
        let expected = if second + 1 < DISAGREE_TICKS {
            (0, Some(0.5), SampleFlags::NONE)
        } else {
            (0, None, SampleFlags::SOURCE_ERROR)
        };
        assert_eq!(out.entries()[0], expected, "second {second}");
        f.advance(1);
    }
    // Without a D3DKMT temperature there is nothing to compare: the values are used.
    *f.reference.lock().unwrap() = None;
    f.read_values(id, &[(AgentMetric::Usage, 0.5)]);
    out.clear();
    p.sample(&f.ctx(), &mut out).unwrap();
    assert_eq!(out.entries()[0], (0, Some(0.5), SampleFlags::NONE));
}

/// SG3A-F02: the `adl` provider has no reference of its own; it follows the `adlx` provider's verdict, so the
/// memory activity of an excluded GPU is SOURCE_ERROR too, and usable again once the GPU agrees.
#[test]
fn the_adl_series_of_an_excluded_gpu_is_a_source_error() {
    let f = fixture();
    let id = f.agent_with(vec![
        AgentMetric::Usage,
        AgentMetric::Temperature,
        AgentMetric::MemoryActivity,
    ]);
    let mut adlx = f.provider();
    let mut adl = GpuProvider::new(Arc::clone(&f.hub), SOURCE_ADL, None);
    assert_eq!(adl.describe().len(), 1);
    *f.reference.lock().unwrap() = Some(30.0);
    let mut out = FrameWriter::new();
    let tick =
        |temperature: f64, out: &mut FrameWriter, adlx: &mut GpuProvider, adl: &mut GpuProvider| {
            f.read_values(
                id,
                &[
                    (AgentMetric::Usage, 0.5),
                    (AgentMetric::Temperature, temperature),
                    (AgentMetric::MemoryActivity, 0.25),
                ],
            );
            out.clear();
            adlx.sample(&f.ctx(), out).unwrap();
            out.clear();
            adl.sample(&f.ctx(), out).unwrap();
            f.advance(1);
            out.entries()[0]
        };
    for _ in 1..DISAGREE_TICKS {
        assert_eq!(
            tick(60.0, &mut out, &mut adlx, &mut adl),
            (0, Some(0.25), SampleFlags::NONE)
        );
    }
    assert_eq!(
        tick(60.0, &mut out, &mut adlx, &mut adl),
        (0, None, SampleFlags::SOURCE_ERROR)
    );
    assert_eq!(
        tick(35.0, &mut out, &mut adlx, &mut adl),
        (0, Some(0.25), SampleFlags::NONE)
    );
}

/// SG3AR-F01: a GPU declared with the ADL metric only gives the `adlx` provider no series, but it is judged all the
/// same: when D3DKMT has a temperature for it and the agent sends none, its memory activity is SOURCE_ERROR after
/// 10 s.
#[test]
fn a_gpu_declared_with_the_adl_metric_only_is_judged() {
    let f = fixture();
    let id = f.agent_with(vec![AgentMetric::MemoryActivity]);
    let mut adlx = f.provider();
    let mut adl = GpuProvider::new(Arc::clone(&f.hub), SOURCE_ADL, None);
    assert_eq!(adlx.describe().len(), 0);
    assert_eq!(adl.describe().len(), 1);
    *f.reference.lock().unwrap() = Some(30.0);
    let mut out = FrameWriter::new();
    for second in 0..DISAGREE_TICKS {
        f.read_values(id, &[(AgentMetric::MemoryActivity, 0.25)]);
        out.clear();
        adlx.sample(&f.ctx(), &mut out).unwrap();
        out.clear();
        adl.sample(&f.ctx(), &mut out).unwrap();
        f.advance(1);
        let expected = if second + 1 < DISAGREE_TICKS {
            (0, Some(0.25), SampleFlags::NONE)
        } else {
            (0, None, SampleFlags::SOURCE_ERROR)
        };
        assert_eq!(out.entries()[0], expected, "second {second}");
    }
}

/// SG3AR-F01: values that no judge cross-checked are not used. An `adl` provider whose judge does not sample (or
/// stopped) writes SOURCE_ERROR, and a verdict older than the freshness limit does not count.
#[test]
fn values_without_a_recent_verdict_are_a_source_error() {
    let f = fixture();
    let id = f.agent_with(vec![AgentMetric::Temperature, AgentMetric::MemoryActivity]);
    let mut adlx = f.provider();
    let mut adl = GpuProvider::new(Arc::clone(&f.hub), SOURCE_ADL, None);
    let mut out = FrameWriter::new();
    f.read_values(
        id,
        &[
            (AgentMetric::Temperature, 30.0),
            (AgentMetric::MemoryActivity, 0.25),
        ],
    );
    adl.sample(&f.ctx(), &mut out).unwrap();
    assert_eq!(
        out.entries()[0],
        (0, None, SampleFlags::SOURCE_ERROR),
        "never judged"
    );
    out.clear();
    adlx.sample(&f.ctx(), &mut out).unwrap();
    out.clear();
    adl.sample(&f.ctx(), &mut out).unwrap();
    assert_eq!(
        out.entries()[0],
        (0, Some(0.25), SampleFlags::NONE),
        "judged"
    );
    f.advance(3);
    f.read_values(
        id,
        &[
            (AgentMetric::Temperature, 30.0),
            (AgentMetric::MemoryActivity, 0.25),
        ],
    );
    out.clear();
    adl.sample(&f.ctx(), &mut out).unwrap();
    assert_eq!(
        out.entries()[0],
        (0, None, SampleFlags::SOURCE_ERROR),
        "judged 3 s ago"
    );
}

/// CP.1: the `nvml` provider describes the NVML metrics of an NVIDIA GPU under source `nvml`, and the `adlx` judge
/// compares the NVML die temperature with D3DKMT's, so an NVIDIA GPU whose temperature disagrees is excluded too.
#[test]
fn the_nvml_series_follow_the_judge_with_the_nvml_temperature() {
    let f = fixture();
    let id = f.agent_with(vec![
        AgentMetric::NvmlUsage,
        AgentMetric::NvmlTemperature,
        AgentMetric::NvmlPcieTx,
    ]);
    let mut adlx = f.provider();
    let mut nvml = GpuProvider::new(Arc::clone(&f.hub), SOURCE_NVML, None);
    assert_eq!(adlx.describe().len(), 0);
    let described: Vec<(String, String)> = nvml
        .describe()
        .into_iter()
        .map(|d| {
            (
                d.key.metric.as_str().to_owned(),
                d.key.source.as_str().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        described,
        [
            ("gpu.util".to_owned(), "nvml".to_owned()),
            ("gpu.temp".to_owned(), "nvml".to_owned()),
            ("gpu.pcie.tx".to_owned(), "nvml".to_owned()),
        ]
    );
    *f.reference.lock().unwrap() = Some(30.0);
    let mut out = FrameWriter::new();
    let mut tick = |temperature: f64| {
        f.read_values(
            id,
            &[
                (AgentMetric::NvmlUsage, 0.5),
                (AgentMetric::NvmlTemperature, temperature),
                (AgentMetric::NvmlPcieTx, 1e6),
            ],
        );
        out.clear();
        adlx.sample(&f.ctx(), &mut out).unwrap();
        out.clear();
        nvml.sample(&f.ctx(), &mut out).unwrap();
        f.advance(1);
        out.entries()[0]
    };
    assert_eq!(tick(33.0), (0, Some(0.5), SampleFlags::NONE), "agrees");
    for _ in 1..DISAGREE_TICKS {
        tick(60.0);
    }
    assert_eq!(
        tick(60.0),
        (0, None, SampleFlags::SOURCE_ERROR),
        "disagrees for 10 s"
    );
}
