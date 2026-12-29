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
    fixture_knowing(vec![KNOWN.to_owned()])
}

/// The fixture with a D3DKMT that lists the GPUs `instances`.
fn fixture_knowing(instances: Vec<String>) -> Fixture {
    let qpc = Arc::new(AtomicU64::new(100 * FREQ));
    let clock = Arc::clone(&qpc);
    Fixture {
        hub: Arc::new(AgentHub::with(
            DEFAULT_CONFIGURE,
            Box::new(|| Some(1)),
            Box::new(move || {
                Some(Ok(instances
                    .iter()
                    .map(|i| EntityKey::gpu(i).unwrap())
                    .collect()))
            }),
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

/// Item 648 (BC-3896): an agent that is connected and counted cannot make the window say that no agent runs in the
/// session, or promise that Perfy tries a part again within the hour: its `NoAgentInSession` and `PartRestarting`,
/// in any status, reach the source as `Transient`.
#[test]
fn an_agents_reason_that_only_the_collector_derives_is_transient() {
    let f = fixture();
    let mut p = f.provider();
    let id = f.agent();
    for reason in [ReasonCode::NoAgentInSession, ReasonCode::PartRestarting] {
        for status in [
            SourceStatus::Unavailable {
                reason,
                detail: "sent by the agent".to_owned(),
            },
            SourceStatus::Disabled { reason },
        ] {
            f.hub
                .apply(id, AgentMessage::GpuStatus(status.clone()))
                .unwrap();
            assert_eq!(
                absent(p.sample(&f.ctx(), &mut FrameWriter::new())),
                Some(ReasonCode::Transient),
                "{status:?}"
            );
        }
    }
}

/// SG3a-03: values of a GPU whose edge temperature stays more than 10 °C from D3DKMT's for 10 s are not used;
/// item 309 (ING-07): from the first disagreeing second they are not written as readings (STALE; before, the
/// first 9 s were written with flag NONE).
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
            (0, None, SampleFlags::STALE)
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

/// Ticks of the fixture's agent with the edge temperature `edge` while the reference is `reference`; the flags of
/// the usage value at each tick.
fn flags_over(
    f: &Fixture,
    p: &mut GpuProvider,
    id: u64,
    reference: Option<f64>,
    edge: f64,
    ticks: u32,
) -> Vec<SampleFlags> {
    *f.reference.lock().unwrap() = reference;
    let mut out = FrameWriter::new();
    (0..ticks)
        .map(|_| {
            f.read(id, 0.5, edge);
            out.clear();
            p.sample(&f.ctx(), &mut out).unwrap();
            f.advance(1);
            out.entries()[0].2
        })
        .collect()
}

/// SG3a-03 with the settle gate (item 261): the reference is not read during a settle time of the D3DKMT calls.
/// An excluded GPU stays excluded while its reference cannot be read (it became "not excluded" at the first tick
/// without one), for `HOLD_TICKS` ticks; after them it counts as a GPU without a D3DKMT temperature.
#[test]
fn an_excluded_gpu_stays_excluded_while_its_reference_cannot_be_read() {
    let f = fixture();
    let mut p = f.provider();
    let id = f.agent();
    p.description_changed();
    let _ = flags_over(&f, &mut p, id, Some(30.0), 60.0, DISAGREE_TICKS);
    let without = flags_over(&f, &mut p, id, None, 60.0, HOLD_TICKS + 1);
    let held = without
        .iter()
        .take_while(|flags| **flags == SampleFlags::SOURCE_ERROR)
        .count();
    assert_eq!(
        (held, without.last().copied()),
        (HOLD_TICKS as usize, Some(SampleFlags::NONE))
    );
}

/// The count of disagreeing ticks is kept across ticks without a reference: nine disagreeing ticks, a settle time,
/// and one more disagreeing tick exclude the GPU (the count started again at zero after every tick without one).
/// Security review of item 309 (L1): while there is no reference, a count below the exclusion is not held as
/// Suspect, so the values are written (with nothing compared they were STALE for the whole settle time).
#[test]
fn ticks_without_a_reference_do_not_reset_the_disagreement_count() {
    let f = fixture();
    let mut p = f.provider();
    let id = f.agent();
    p.description_changed();
    let before = flags_over(&f, &mut p, id, Some(30.0), 60.0, DISAGREE_TICKS - 1);
    let during = flags_over(&f, &mut p, id, None, 60.0, 20);
    let after = flags_over(&f, &mut p, id, Some(30.0), 60.0, 1);
    assert_eq!(
        (
            before.iter().all(|flags| *flags == SampleFlags::STALE),
            during.iter().all(|flags| *flags == SampleFlags::NONE),
            after
        ),
        (true, true, vec![SampleFlags::SOURCE_ERROR])
    );
}

/// A GPU that was never compared (D3DKMT has no temperature for it) is not excluded, as before.
#[test]
fn a_gpu_without_any_reference_is_not_excluded() {
    let f = fixture();
    let mut p = f.provider();
    let id = f.agent();
    p.description_changed();
    let flags = flags_over(&f, &mut p, id, None, 60.0, HOLD_TICKS + 5);
    assert!(flags.iter().all(|flags| *flags == SampleFlags::NONE));
}

// --- a GPU dropped from the declaration and declared again (review R2 L1, BC-2983) ------------------------------

/// The agent `id` declares `instances` with usage and temperature, and the provider takes the declaration.
fn redeclare(f: &Fixture, p: &mut GpuProvider, id: u64, instances: &[&str]) {
    let decls = instances
        .iter()
        .map(|i| GpuDecl {
            instance: GpuInstance::new(i).unwrap(),
            supported: vec![AgentMetric::Usage, AgentMetric::Temperature],
            unsupported: Vec::new(),
        })
        .collect();
    f.hub.apply(id, AgentMessage::Gpus(decls)).unwrap();
    p.description_changed();
}

/// `ticks` ticks of the provider without readings of the agent.
fn idle_ticks(f: &Fixture, p: &mut GpuProvider, ticks: u32) {
    for _ in 0..ticks {
        p.sample(&f.ctx(), &mut FrameWriter::new()).unwrap();
        f.advance(1);
    }
}

/// An excluded GPU that the agent drops from its declaration for `dropped` ticks and declares again; the flags of
/// its first tick after that, with the reference `after`.
fn after_dropping_for(dropped: u32, after: Option<f64>) -> SampleFlags {
    let f = fixture();
    let mut p = f.provider();
    let id = f.agent();
    p.description_changed();
    let _ = flags_over(&f, &mut p, id, Some(30.0), 60.0, DISAGREE_TICKS);
    redeclare(&f, &mut p, id, &[]);
    idle_ticks(&f, &mut p, dropped);
    redeclare(&f, &mut p, id, &[KNOWN]);
    flags_over(&f, &mut p, id, after, 60.0, 1)[0]
}

/// The GPU's state was dropped with the declaration: declared again during a settle time it was "never compared",
/// so not excluded at once (the hold of DEC-240 bypassed).
#[test]
fn an_excluded_gpu_dropped_and_declared_again_stays_excluded_while_its_reference_cannot_be_read() {
    let f = fixture();
    let mut p = f.provider();
    let id = f.agent();
    p.description_changed();
    let _ = flags_over(&f, &mut p, id, Some(30.0), 60.0, DISAGREE_TICKS);
    *f.reference.lock().unwrap() = None;
    redeclare(&f, &mut p, id, &[]);
    idle_ticks(&f, &mut p, 1);
    redeclare(&f, &mut p, id, &[KNOWN]);
    let flags = flags_over(&f, &mut p, id, None, 60.0, 20);
    assert!(
        flags
            .iter()
            .all(|flags| *flags == SampleFlags::SOURCE_ERROR),
        "{flags:?}"
    );
}

/// With the reference present, the GPU declared again meets its kept count: excluded at its first tick, not after
/// ten (dropping and declaring it again gave the agent 9 of every 11 ticks).
#[test]
fn an_excluded_gpu_dropped_and_declared_again_is_excluded_at_its_first_tick() {
    assert_eq!(after_dropping_for(1, Some(30.0)), SampleFlags::SOURCE_ERROR);
}

/// The ticks a GPU is not declared count as ticks without a reference: the hold ends after `HOLD_TICKS` such ticks
/// in all, as for a declared GPU, and a GPU dropped for longer starts fresh.
#[test]
fn a_gpu_dropped_for_longer_than_the_hold_starts_fresh() {
    assert_eq!(
        [
            after_dropping_for(HOLD_TICKS - 1, None),
            after_dropping_for(HOLD_TICKS, None)
        ],
        [SampleFlags::SOURCE_ERROR, SampleFlags::NONE]
    );
}

/// The cross-check keeps a state for at most `MAX_COMPARED` GPUs, and past it the states that are not excluded go
/// first (review R2-b finding 2): an agent that drops an excluded GPU and declares more other GPUs with a reference
/// than the cap, a declaration at a time, neither evicts its state (it was "never compared" when declared again)
/// nor grows the map beyond the cap.
#[test]
fn the_cross_check_keeps_an_excluded_state_over_the_cap() {
    let per_declaration = perfy_wire::agent::MAX_GPUS;
    let instances: Vec<String> = (0..=MAX_COMPARED + per_declaration)
        .map(|i| format!(r"PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_C0\4&1&0&{i}"))
        .collect();
    let all: Vec<&str> = instances.iter().map(String::as_str).collect();
    let f = fixture_knowing(instances.clone());
    let mut p = f.provider();
    let id = f.agent();
    *f.reference.lock().unwrap() = Some(30.0);
    // Without readings, a GPU with a reference disagrees: the first GPU is excluded after DISAGREE_TICKS ticks.
    redeclare(&f, &mut p, id, &all[..1]);
    idle_ticks(&f, &mut p, DISAGREE_TICKS);
    // The others, one tick each (one disagreeing tick: not excluded), more than the cap in all.
    for others in all[1..].chunks(per_declaration) {
        redeclare(&f, &mut p, id, others);
        idle_ticks(&f, &mut p, 1);
    }
    let kept = p.disagree.len();
    *f.reference.lock().unwrap() = None;
    redeclare(&f, &mut p, id, &all[..1]);
    idle_ticks(&f, &mut p, 1);
    assert_eq!(
        (
            f.hub.gpu_verdict(&gpu(all[0])).map(|(_, e)| e),
            kept <= MAX_COMPARED
        ),
        (Some(Verdict::Excluded), true)
    );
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
            (0, None, SampleFlags::STALE)
        } else {
            (0, None, SampleFlags::SOURCE_ERROR)
        };
        assert_eq!(out.entries()[0], expected, "second {second}");
        f.advance(1);
    }
    // Once the reference is gone the exclusion lasts for HOLD_TICKS ticks, then the values are used again:
    // `an_excluded_gpu_stays_excluded_while_its_reference_cannot_be_read`.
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
            (0, None, SampleFlags::STALE)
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
            (0, None, SampleFlags::STALE)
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

// --- each reading once (item 309, ING-12) and the values of a suspect GPU (ING-07) ----------------------------

/// A second GPU of the fixture's D3DKMT.
const SECOND: &str = r"PCI\VEN_1002&DEV_13C0&SUBSYS_00000000&REV_C0\4&2&0&0";

/// One tick of `p` at the fixture's clock: the entries written.
fn tick_of(f: &Fixture, p: &mut GpuProvider) -> Vec<(usize, Option<f64>, SampleFlags)> {
    let mut out = FrameWriter::new();
    p.sample(&f.ctx(), &mut out).unwrap();
    out.entries().to_vec()
}

/// Security review of item 309 (M2): the agent's GPU source Degraded (a GPU whose ADLX timestamp the driver does not
/// keep, its values sent without that check) keeps the values written and reports the source Degraded with the
/// agent's reason and detail, through the frame writer, where the status was dropped; a reason only the collector
/// derives is Transient as received (L-1).
#[test]
fn a_degraded_agent_gpu_source_keeps_its_values_and_reports_its_reason() {
    let f = fixture();
    let mut p = f.provider();
    let id = f.agent();
    p.description_changed();
    for (reason, received) in [
        (ReasonCode::NotSupported, ReasonCode::NotSupported),
        (ReasonCode::StopNotRecorded, ReasonCode::Transient),
    ] {
        let detail = "the driver does not advance the ADLX timestamp of GPU 0".to_owned();
        f.hub
            .apply(
                id,
                AgentMessage::GpuStatus(SourceStatus::Degraded {
                    reason,
                    detail: detail.clone(),
                }),
            )
            .unwrap();
        f.read(id, 0.25, 40.0);
        let mut out = FrameWriter::new();
        p.sample(&f.ctx(), &mut out).unwrap();
        assert_eq!(out.entries()[0], (0, Some(0.25), SampleFlags::NONE));
        assert_eq!(out.take_degraded(), Some((received, detail)));
        f.advance(1);
    }
    f.hub
        .apply(id, AgentMessage::GpuStatus(SourceStatus::Ok))
        .unwrap();
    f.read(id, 0.3, 41.0);
    let mut out = FrameWriter::new();
    p.sample(&f.ctx(), &mut out).unwrap();
    assert_eq!(out.take_degraded(), None);
}

/// Security review of item 309 (L1): a GPU suspect (fewer than DISAGREE_TICKS disagreeing seconds) whose D3DKMT
/// reference then cannot be read agrees while there is none, so its values are written; before, the Suspect verdict
/// was held up to HOLD_TICKS and the values were STALE for nothing compared. When the reference comes back and still
/// disagrees, the kept count goes on (Suspect again, then excluded at the tenth disagreeing second).
#[test]
fn a_suspect_gpu_agrees_while_its_reference_cannot_be_read() {
    let f = fixture();
    let mut p = f.provider();
    let id = f.agent();
    p.description_changed();
    let suspect = flags_over(&f, &mut p, id, Some(30.0), 60.0, 3);
    let without = flags_over(&f, &mut p, id, None, 60.0, 30);
    let back = flags_over(&f, &mut p, id, Some(30.0), 60.0, DISAGREE_TICKS - 3);
    assert_eq!(suspect, [SampleFlags::STALE; 3]);
    assert!(
        without.iter().all(|flags| *flags == SampleFlags::NONE),
        "{without:?}"
    );
    assert_eq!(back.last(), Some(&SampleFlags::SOURCE_ERROR), "{back:?}");
    assert!(
        back[..back.len() - 1]
            .iter()
            .all(|flags| *flags == SampleFlags::STALE)
    );
}

/// Item 309 (ING-12, DEC-223): a reading is written once; a tick without a newer reading writes nothing for the
/// series while the reading is within one interval and 0.8 s, then the series is STALE. This is what the agent's
/// leaving out a read whose ADLX timestamp did not advance (ING-07), or a stop, gives. Before, the reading was
/// written again at every tick for 2.5 s.
#[test]
fn a_reading_is_written_once_and_carried_one_interval_and_the_slack() {
    let f = fixture();
    let mut p = f.provider();
    let id = f.agent();
    p.description_changed();
    f.read(id, 0.25, 40.0);
    assert_eq!(
        tick_of(&f, &mut p),
        [
            (0, Some(0.25), SampleFlags::NONE),
            (1, Some(40.0), SampleFlags::NONE)
        ]
    );
    f.advance(1);
    assert_eq!(tick_of(&f, &mut p), [], "the same reading 1 s later");
    f.advance(1);
    assert_eq!(
        tick_of(&f, &mut p),
        [(0, None, SampleFlags::STALE), (1, None, SampleFlags::STALE)],
        "2 s old"
    );
    f.read(id, 0.5, 41.0);
    assert_eq!(
        tick_of(&f, &mut p),
        [
            (0, Some(0.5), SampleFlags::NONE),
            (1, Some(41.0), SampleFlags::NONE)
        ]
    );
}

/// Item 309 (ING-07): one read the agent leaves out (its ADLX timestamp did not advance) is no disagreement with
/// D3DKMT: the judge keeps comparing the edge temperature of the last reading for two intervals and 0.5 s, so the
/// GPU stays usable, and the tick has no sample (the reading was written).
#[test]
fn one_read_the_agent_left_out_does_not_make_the_gpu_suspect() {
    let f = fixture();
    let mut p = f.provider();
    let id = f.agent();
    p.description_changed();
    *f.reference.lock().unwrap() = Some(40.0);
    f.read(id, 0.25, 41.0);
    assert_eq!(tick_of(&f, &mut p).len(), 2);
    f.advance(1);
    assert_eq!(tick_of(&f, &mut p), [], "the left-out read: no sample");
    f.advance(1);
    f.read(id, 0.3, 41.5);
    assert_eq!(
        tick_of(&f, &mut p),
        [
            (0, Some(0.3), SampleFlags::NONE),
            (1, Some(41.5), SampleFlags::NONE)
        ]
    );
}

/// Item 309 (ING-07): from its first second more than 10 °C from D3DKMT's temperature, a GPU's values are STALE (no
/// value), where the first 9 s were written as readings; the other GPU, which agrees, keeps its values.
#[test]
fn a_suspect_gpu_is_stale_from_its_first_disagreeing_second_and_the_other_gpu_keeps_its_values() {
    let f = fixture_knowing(vec![KNOWN.to_owned(), SECOND.to_owned()]);
    let mut p = f.provider();
    let id = f.agent();
    redeclare(&f, &mut p, id, &[KNOWN, SECOND]);
    *f.reference.lock().unwrap() = Some(40.0);
    let value = |gpu: u8, metric: AgentMetric, value: f64| GpuValue { gpu, metric, value };
    let mut seen = Vec::new();
    for edge in [41.0, 60.0, 60.0, 41.0] {
        f.hub
            .apply(
                id,
                AgentMessage::Samples(Samples {
                    qpc: f.qpc.load(Ordering::SeqCst),
                    values: vec![
                        value(0, AgentMetric::Usage, 0.5),
                        value(0, AgentMetric::Temperature, edge),
                        value(1, AgentMetric::Usage, 0.25),
                        value(1, AgentMetric::Temperature, 41.0),
                    ],
                }),
            )
            .unwrap();
        let entries = tick_of(&f, &mut p);
        let usage = |i: usize| entries.iter().find(|e| e.0 == i).map(|e| (e.1, e.2));
        seen.push((usage(0), usage(2)));
        f.advance(1);
    }
    let other = Some((Some(0.25), SampleFlags::NONE));
    assert_eq!(
        seen,
        [
            (Some((Some(0.5), SampleFlags::NONE)), other),
            (Some((None, SampleFlags::STALE)), other),
            (Some((None, SampleFlags::STALE)), other),
            (Some((Some(0.5), SampleFlags::NONE)), other)
        ]
    );
}

// --- the D3DKMT reference (item 261, BC-784) ------------------------------------------------------------------

const OTHER: &str = r"PCI\VEN_10DE&DEV_2684\4&3&0&0";

/// What one scripted D3DKMT call answers through the settle gate.
#[derive(Clone)]
enum Answer<T> {
    /// A settle time runs: nothing was called.
    Postponed,
    Failed,
    Ok(T),
}

impl<T> Answer<T> {
    fn gated(self) -> Gated<T> {
        match self {
            Answer::Postponed => None,
            Answer::Failed => Some(Err(perfy_win::Error::Timeout { api: "scripted" })),
            Answer::Ok(t) => Some(Ok(t)),
        }
    }
}

/// A scripted D3DKMT: the answers of the enumerations in order (failed once the script is over), and the answer of
/// a read per adapter.
struct Scripted {
    enumerations: std::collections::VecDeque<Answer<Vec<(EntityKey, u8)>>>,
    reads: HashMap<u8, Answer<u32>>,
    /// The enumerations asked for.
    asked: u32,
}

impl ReferenceSource for Scripted {
    type Adapter = u8;

    fn enumerate(&mut self) -> Gated<Vec<(EntityKey, u8)>> {
        self.asked += 1;
        self.enumerations
            .pop_front()
            .unwrap_or(Answer::Failed)
            .gated()
    }

    fn read(&mut self, adapter: &u8) -> Gated<u32> {
        self.reads
            .get(adapter)
            .cloned()
            .unwrap_or(Answer::Failed)
            .gated()
    }
}

fn adapters(
    enumerations: Vec<Answer<Vec<(EntityKey, u8)>>>,
    reads: &[(u8, Answer<u32>)],
) -> Adapters<Scripted> {
    Adapters::new(Scripted {
        enumerations: enumerations.into(),
        reads: reads.iter().cloned().collect(),
        asked: 0,
    })
}

fn gpu(instance: &str) -> EntityKey {
    EntityKey::gpu(instance).unwrap()
}

fn at(start: Instant, secs: u64) -> Instant {
    start + Duration::from_secs(secs)
}

/// The reference's answers at 0, 1 and 2 s and the enumerations asked for, after a first enumeration answered
/// `first` and the next one listed the GPU.
fn after_a_first_enumeration_that(first: Answer<Vec<(EntityKey, u8)>>) -> (Vec<Option<f64>>, u32) {
    let mut a = adapters(
        vec![first, Answer::Ok(vec![(gpu(KNOWN), 1)])],
        &[(1, Answer::Ok(450))],
    );
    let start = Instant::now();
    let answers = (0..3)
        .map(|s| a.temperature(&gpu(KNOWN), at(start, s)))
        .collect();
    (answers, a.source.asked)
}

#[test]
fn a_failed_first_enumeration_is_asked_again_and_then_gives_the_reference() {
    assert_eq!(
        after_a_first_enumeration_that(Answer::Failed),
        (vec![None, Some(45.0), Some(45.0)], 2)
    );
}

#[test]
fn a_postponed_first_enumeration_is_asked_again_and_then_gives_the_reference() {
    assert_eq!(
        after_a_first_enumeration_that(Answer::Postponed),
        (vec![None, Some(45.0), Some(45.0)], 2)
    );
}

/// A successful enumeration that lists no GPU is a list: kept, not asked again at each call; a GPU it does not have
/// opens the adapters again after [`REOPEN_AFTER`] (a device change).
#[test]
fn an_enumeration_without_a_gpu_is_kept_until_the_reopen_time() {
    let mut a = adapters(
        vec![Answer::Ok(Vec::new()), Answer::Ok(vec![(gpu(KNOWN), 1)])],
        &[(1, Answer::Ok(450))],
    );
    let start = Instant::now();
    for s in 0..30 {
        assert_eq!(a.temperature(&gpu(KNOWN), at(start, s)), None, "{s} s");
    }
    assert_eq!(a.source.asked, 1, "kept for 30 s");
    assert_eq!(a.temperature(&gpu(KNOWN), at(start, 30)), Some(45.0));
}

/// A handle that fails (it predates a driver reset) is replaced by the enumeration 30 s later; the other GPU keeps
/// its reference meanwhile.
#[test]
fn a_failed_read_reopens_the_adapters_after_30_s_and_the_other_gpu_keeps_its_reference() {
    let mut a = adapters(
        vec![
            Answer::Ok(vec![(gpu(KNOWN), 1), (gpu(OTHER), 2)]),
            Answer::Ok(vec![(gpu(KNOWN), 3), (gpu(OTHER), 4)]),
        ],
        &[
            (1, Answer::Failed),
            (2, Answer::Ok(500)),
            (3, Answer::Ok(450)),
            (4, Answer::Ok(510)),
        ],
    );
    let start = Instant::now();
    for s in 0..30 {
        assert_eq!(a.temperature(&gpu(KNOWN), at(start, s)), None, "{s} s");
        assert_eq!(
            a.temperature(&gpu(OTHER), at(start, s)),
            Some(50.0),
            "{s} s"
        );
    }
    assert_eq!(a.source.asked, 1, "at most one enumeration per 30 s");
    assert_eq!(a.temperature(&gpu(KNOWN), at(start, 30)), Some(45.0));
    assert_eq!(a.temperature(&gpu(OTHER), at(start, 30)), Some(51.0));
}

/// A reopen that fails keeps the list it had and is asked again 30 s later.
#[test]
fn a_failed_reopen_keeps_the_list_and_is_asked_again_30_s_later() {
    let mut a = adapters(
        vec![
            Answer::Ok(vec![(gpu(KNOWN), 1), (gpu(OTHER), 2)]),
            Answer::Failed,
            Answer::Ok(vec![(gpu(KNOWN), 3), (gpu(OTHER), 2)]),
        ],
        &[
            (1, Answer::Failed),
            (2, Answer::Ok(500)),
            (3, Answer::Ok(450)),
        ],
    );
    let start = Instant::now();
    assert_eq!(a.temperature(&gpu(KNOWN), start), None);
    assert_eq!(a.temperature(&gpu(KNOWN), at(start, 30)), None);
    assert_eq!(
        a.temperature(&gpu(OTHER), at(start, 31)),
        Some(50.0),
        "list kept"
    );
    assert_eq!(a.temperature(&gpu(KNOWN), at(start, 59)), None);
    assert_eq!(a.source.asked, 2);
    assert_eq!(a.temperature(&gpu(KNOWN), at(start, 60)), Some(45.0));
}

/// A read the gate postpones answers nothing and is no reason to open the adapters again.
#[test]
fn a_postponed_read_answers_nothing_and_reopens_nothing() {
    let mut a = adapters(
        vec![Answer::Ok(vec![(gpu(KNOWN), 1)])],
        &[(1, Answer::Postponed)],
    );
    let start = Instant::now();
    assert_eq!(a.temperature(&gpu(KNOWN), start), None);
    assert_eq!(a.temperature(&gpu(KNOWN), at(start, 60)), None);
    assert_eq!(a.source.asked, 1);
}
