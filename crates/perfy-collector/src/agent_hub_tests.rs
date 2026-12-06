//! The hub's checks of untrusted agent data (ipc.md §7.3, SG2-08).

use super::*;
use perfy_wire::agent::{CoolerMetric, GpuInstance, GpuValue};
use perfy_wire::ui::{BuildId, ClientKind, Hello};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

const KNOWN: &str = r"PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_C0\4&1&0&0";
const OTHER: &str = r"PCI\VEN_10DE&DEV_2684\4&3&0&0";
const FREQ: u64 = 10_000_000;

struct Fixture {
    hub: AgentHub,
    qpc: Arc<AtomicU64>,
}

fn fixture(console: Option<u32>) -> Fixture {
    let qpc = Arc::new(AtomicU64::new(1_000 * FREQ));
    let clock = Arc::clone(&qpc);
    Fixture {
        hub: AgentHub::with(
            DEFAULT_CONFIGURE,
            Box::new(move || console),
            Box::new(|| Some(Ok(vec![EntityKey::gpu(KNOWN).unwrap()]))),
            Box::new(move || (clock.load(Ordering::SeqCst), FREQ)),
        ),
        qpc,
    }
}

fn identity(session: u32) -> Identity {
    Identity {
        session,
        sid: "S-1-5-21-1-2-3-1001".to_owned(),
        pid: 100 + session,
    }
}

fn decl(instance: &str, supported: Vec<AgentMetric>) -> GpuDecl {
    GpuDecl {
        instance: GpuInstance::new(instance).unwrap(),
        supported,
        unsupported: Vec::new(),
    }
}

fn samples(qpc: u64, values: &[(u8, AgentMetric, f64)]) -> AgentMessage {
    AgentMessage::Samples(Samples {
        qpc,
        values: values
            .iter()
            .map(|&(gpu, metric, value)| GpuValue { gpu, metric, value })
            .collect(),
    })
}

fn known() -> EntityKey {
    EntityKey::gpu(KNOWN).unwrap()
}

/// A hub with one agent in session 1 (the console) that declared the known GPU (index 1) after an unknown one
/// (index 0), both with usage and temperature.
fn declared() -> (Fixture, AgentId) {
    let f = fixture(Some(1));
    let id = f.hub.register(identity(1)).unwrap();
    let both = vec![AgentMetric::Usage, AgentMetric::Temperature];
    f.hub
        .apply(
            id,
            AgentMessage::Gpus(vec![decl(OTHER, both.clone()), decl(KNOWN, both)]),
        )
        .unwrap();
    (f, id)
}

#[test]
fn one_agent_per_session_and_a_free_slot_after_it_leaves() {
    let f = fixture(Some(1));
    let first = f.hub.register(identity(1)).unwrap();
    assert_eq!(f.hub.register(identity(1)), Err(Refused::SessionTaken));
    let other = f.hub.register(identity(2)).unwrap();
    assert_ne!(first, other);
    assert_eq!(f.hub.connected(), 2);
    f.hub.unregister(first);
    assert!(f.hub.register(identity(1)).is_ok());
}

#[test]
fn only_the_console_session_agent_counts() {
    let f = fixture(Some(1));
    assert!(f.hub.no_agent_in_session());
    let other = f.hub.register(identity(2)).unwrap();
    f.hub
        .apply(other, AgentMessage::GameMode(GameMode::On))
        .unwrap();
    assert!(f.hub.no_agent_in_session());
    assert_eq!(f.hub.session_values(), None);
    let mine = f.hub.register(identity(1)).unwrap();
    assert!(!f.hub.no_agent_in_session());
    assert_eq!(f.hub.active_identity().unwrap().pid, 101);
    assert_eq!(
        f.hub.session_values(),
        Some(SessionValues {
            interactive: None,
            game_mode: None,
            game_listed: None,
            refresh_hz: None,
            display_index: None,
        })
    );
    f.hub.unregister(mine);
    // No console session at all (a session switch in progress).
    let none = fixture(None);
    none.hub.register(identity(1)).unwrap();
    assert!(none.hub.no_agent_in_session());
}

#[test]
fn a_second_hello_ends_the_connection() {
    let f = fixture(Some(1));
    let id = f.hub.register(identity(1)).unwrap();
    let hello = AgentMessage::Hello {
        req_id: 2,
        hello: Hello {
            proto_version: 1,
            build_id: BuildId::new("x").unwrap(),
            client_kind: ClientKind::Agent,
        },
    };
    assert!(f.hub.apply(id, hello).is_err());
    assert!(
        f.hub.apply(id + 1, AgentMessage::Heartbeat).is_err(),
        "unknown id"
    );
}

#[test]
fn only_gpus_the_collector_knows_are_kept() {
    let (f, id) = declared();
    let (generation, gpus) = f.hub.gpus().unwrap();
    assert_eq!(generation, 1);
    assert_eq!(gpus.len(), 1);
    assert_eq!(gpus[0].entity, known());
    assert_eq!(f.hub.counters_of(id).unwrap().unknown_gpus, 1);
}

/// Values are kept only for a declared GPU and metric; a finite value outside the metric's range is kept for the
/// assembler's plausibility check (DEC-125, stored IMPLAUSIBLE).
#[test]
fn values_are_kept_only_when_declared_supported_and_finite() {
    let (f, id) = declared();
    let t = 1_000 * FREQ;
    f.hub
        .apply(
            id,
            samples(
                t,
                &[
                    (1, AgentMetric::Usage, 0.5),
                    // The unknown GPU, an undeclared metric.
                    (0, AgentMetric::Usage, 0.5),
                    (1, AgentMetric::Clock, 1e9),
                    // Out of range: kept.
                    (1, AgentMetric::Temperature, 400.0),
                    // A GPU index beyond the declaration.
                    (7, AgentMetric::Temperature, 40.0),
                ],
            ),
        )
        .unwrap();
    assert_eq!(
        (
            f.hub.reading(&known(), AgentMetric::Usage),
            f.hub.reading(&known(), AgentMetric::Temperature),
            f.hub.counters_of(id).unwrap().rejected
        ),
        (
            Some(Reading { qpc: t, value: 0.5 }),
            Some(Reading {
                qpc: t,
                value: 400.0
            }),
            3
        )
    );
}

/// T5-F07: the hub is the trust boundary for agent values: NaN and infinities are counted and dropped, the
/// largest finite values are kept (the assembler flags them IMPLAUSIBLE).
#[test]
fn non_finite_gpu_values_are_dropped_and_extreme_finite_ones_kept() {
    for (value, kept) in [
        (f64::NAN, false),
        (f64::INFINITY, false),
        (f64::NEG_INFINITY, false),
        (f64::MAX, true),
        (-f64::MAX, true),
    ] {
        let (f, id) = declared();
        let t = 1_000 * FREQ;
        f.hub
            .apply(id, samples(t, &[(1, AgentMetric::Temperature, value)]))
            .unwrap();
        assert_eq!(
            (
                f.hub
                    .reading(&known(), AgentMetric::Temperature)
                    .map(|r| r.value.to_bits()),
                f.hub.counters_of(id).unwrap().rejected
            ),
            if kept {
                (Some(value.to_bits()), 0)
            } else {
                (None, 1)
            },
            "{value}"
        );
    }
}

/// T5-F07: the same for cooler values.
#[test]
fn non_finite_cooler_values_are_dropped_and_extreme_finite_ones_kept() {
    for (value, kept) in [
        (f64::NAN, false),
        (f64::INFINITY, false),
        (f64::NEG_INFINITY, false),
        (f64::MAX, true),
        (-f64::MAX, true),
        (350.0, true),
    ] {
        let f = fixture(Some(1));
        let id = f.hub.register(identity(1)).unwrap();
        let t = 1_000 * FREQ;
        f.hub
            .apply(
                id,
                AgentMessage::Cooler(CoolerSample {
                    qpc: t,
                    values: vec![CoolerValue {
                        metric: CoolerMetric::CoolantTemperature,
                        value,
                    }],
                }),
            )
            .unwrap();
        let held = f
            .hub
            .cooler()
            .map(|(_, v)| v.iter().map(|c| c.value.to_bits()).collect::<Vec<_>>());
        assert_eq!(
            (held, f.hub.counters_of(id).unwrap().rejected),
            if kept {
                (Some(vec![value.to_bits()]), 0)
            } else {
                (Some(Vec::new()), 1)
            },
            "{value}"
        );
    }
}

#[test]
fn time_must_not_go_back_or_run_ahead_and_a_pair_comes_once() {
    let (f, id) = declared();
    let t = 1_000 * FREQ;
    f.hub
        .apply(id, samples(t, &[(1, AgentMetric::Usage, 0.1)]))
        .unwrap();
    assert!(
        f.hub
            .apply(id, samples(t - 1, &[(1, AgentMetric::Usage, 0.1)]))
            .is_err()
    );
    assert!(
        f.hub
            .apply(id, samples(t + 2 * FREQ, &[(1, AgentMetric::Usage, 0.1)]))
            .is_err(),
        "2 s ahead"
    );
    assert!(
        f.hub
            .apply(
                id,
                samples(
                    t,
                    &[(1, AgentMetric::Usage, 0.1), (1, AgentMetric::Usage, 0.2)]
                )
            )
            .is_err()
    );
    f.qpc.store(t + 5 * FREQ, Ordering::SeqCst);
    assert!(
        f.hub
            .apply(id, samples(t + 5 * FREQ, &[(1, AgentMetric::Usage, 0.3)]))
            .is_ok()
    );
}

#[test]
fn more_than_two_values_per_series_and_second_are_dropped() {
    let (f, id) = declared();
    let t = 1_000 * FREQ;
    for (i, v) in [0.1, 0.2, 0.3].into_iter().enumerate() {
        f.hub
            .apply(id, samples(t + i as u64, &[(1, AgentMetric::Usage, v)]))
            .unwrap();
    }
    assert_eq!(
        f.hub.reading(&known(), AgentMetric::Usage).unwrap().value,
        0.2
    );
    assert_eq!(f.hub.counters_of(id).unwrap().rate_dropped, 1);
}

#[test]
fn a_new_declaration_forgets_the_old_readings() {
    let (f, id) = declared();
    f.hub
        .apply(id, samples(1_000 * FREQ, &[(1, AgentMetric::Usage, 0.5)]))
        .unwrap();
    f.hub
        .apply(
            id,
            AgentMessage::Gpus(vec![decl(KNOWN, vec![AgentMetric::Usage])]),
        )
        .unwrap();
    assert_eq!(f.hub.reading(&known(), AgentMetric::Usage), None);
    assert_eq!(f.hub.gpus().unwrap().0, 2);
}

#[test]
fn the_interactive_flag_needs_input_within_60_s_and_a_fresh_report() {
    assert_eq!(interactive(Duration::ZERO, 0), Some(true));
    assert_eq!(interactive(Duration::ZERO, 59_999), Some(true));
    assert_eq!(interactive(Duration::ZERO, 60_000), Some(false));
    assert_eq!(interactive(Duration::from_secs(5), 56_000), Some(false));
    assert_eq!(interactive(Duration::from_secs(11), 0), None);
}

/// Item 406: a refresh report is used for three of the agent's 5 s reads, then it is stale (a read that hangs stops
/// the series instead of repeating the last rate); a report of no rate stays none.
#[test]
fn a_refresh_rate_needs_a_report_of_at_most_15_s() {
    assert_eq!(fresh_refresh(Duration::ZERO, Some(144.0)), Some(144.0));
    assert_eq!(
        fresh_refresh(REFRESH_REPORT_MAX_AGE, Some(144.0)),
        Some(144.0)
    );
    assert_eq!(
        fresh_refresh(
            REFRESH_REPORT_MAX_AGE + Duration::from_millis(1),
            Some(144.0)
        ),
        None
    );
    assert_eq!(fresh_refresh(Duration::ZERO, None), None);
    assert_eq!(REFRESH_REPORT_MAX_AGE, Duration::from_secs(15));
}

/// Item 406: the refresh rate of another session's agent is never the console's; the console agent's own report
/// is, and a garbage rate from either is counted against that agent only.
#[test]
fn only_the_console_agents_refresh_rate_is_used_and_garbage_is_counted_per_agent() {
    let f = fixture(Some(1));
    let other = f.hub.register(identity(2)).unwrap();
    let mine = f.hub.register(identity(1)).unwrap();
    let report = |id, hz| {
        f.hub
            .apply(id, AgentMessage::ForegroundRefresh(Some(hz)))
            .unwrap()
    };
    report(other, 240.0);
    assert_eq!(f.hub.session_values().unwrap().refresh_hz, None);
    report(mine, 60.0);
    report(other, -1.0);
    assert_eq!(f.hub.session_values().unwrap().refresh_hz, Some(60.0));
    report(mine, f64::NAN);
    assert_eq!(f.hub.session_values().unwrap().refresh_hz, None);
    assert_eq!(
        (
            f.hub.counters_of(mine).unwrap().rejected,
            f.hub.counters_of(other).unwrap().rejected
        ),
        (1, 1)
    );
    // A report changes no inventory fact: the facts listener is not called for it (no snapshot per report).
    let calls = Arc::new(AtomicU64::new(0));
    let seen = Arc::clone(&calls);
    f.hub.set_facts_listener(Box::new(move || {
        seen.fetch_add(1, Ordering::SeqCst);
    }));
    report(mine, 144.0);
    report(mine, 59.94);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(f.hub.facts().unwrap(), AgentFacts::default());
}

/// Item 466: the display index of another session's agent is never the console's; the console agent's own report
/// is, a report of none ends it, an index is stale after 15 s as the rate it comes with, and a report changes no
/// inventory fact.
#[test]
fn only_the_console_agents_display_index_is_used_while_fresh() {
    let f = fixture(Some(1));
    let other = f.hub.register(identity(2)).unwrap();
    let mine = f.hub.register(identity(1)).unwrap();
    let report = |id, index| {
        f.hub
            .apply(id, AgentMessage::ForegroundDisplay(index))
            .unwrap()
    };
    let index = || f.hub.session_values().unwrap().display_index;
    report(other, Some(2));
    assert_eq!(index(), None);
    report(mine, Some(1));
    report(other, Some(3));
    assert_eq!(index(), Some(1));
    report(mine, None);
    assert_eq!(index(), None, "no display now");
    let calls = Arc::new(AtomicU64::new(0));
    let seen = Arc::clone(&calls);
    f.hub.set_facts_listener(Box::new(move || {
        seen.fetch_add(1, Ordering::SeqCst);
    }));
    report(mine, Some(0));
    assert_eq!(index(), Some(0));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(f.hub.facts().unwrap(), AgentFacts::default());
    assert_eq!(
        f.hub.counters_of(mine).unwrap(),
        Counters::default(),
        "an index the decoder accepted is no rejection"
    );
    assert_eq!(fresh_display(REFRESH_REPORT_MAX_AGE, Some(1)), Some(1));
    assert_eq!(
        fresh_display(REFRESH_REPORT_MAX_AGE + Duration::from_millis(1), Some(1)),
        None
    );
    assert_eq!(fresh_display(Duration::ZERO, None), None);
}

#[test]
fn session_facts_follow_the_last_report() {
    let f = fixture(Some(1));
    let id = f.hub.register(identity(1)).unwrap();
    let volumes = vec![Volume {
        letter: b'C',
        protection: 1,
    }];
    f.hub
        .apply(id, AgentMessage::BitLocker(volumes.clone()))
        .unwrap();
    f.hub
        .apply(id, AgentMessage::GameMode(GameMode::On))
        .unwrap();
    f.hub
        .apply(
            id,
            AgentMessage::Foreground(Some(perfy_wire::agent::ForegroundProcess {
                pid: 4242,
                create_time: 77,
                image: perfy_wire::agent::ImageName::new("cargo.exe").unwrap(),
            })),
        )
        .unwrap();
    assert_eq!(
        f.hub.facts(),
        Some(AgentFacts {
            game_mode: Some(GameMode::On),
            bitlocker: Some(volumes),
            wsl: None,
            displays: None,
            game_bar: None,
        })
    );
    assert_eq!(
        f.hub.foreground(),
        Some(ForegroundReport {
            session: 1,
            pid: 4242,
            create_time: 77,
            image: "cargo.exe".to_owned(),
        }),
        "the session is the pipe client's"
    );
    f.hub.apply(id, AgentMessage::Foreground(None)).unwrap();
    assert_eq!(f.hub.foreground(), None);
}

#[test]
fn the_gpu_source_status_is_the_last_one_sent() {
    let f = fixture(Some(1));
    let id = f.hub.register(identity(1)).unwrap();
    assert_eq!(f.hub.gpu_status(), None);
    let refused = SourceStatus::Unavailable {
        reason: perfy_model::status::ReasonCode::HashNotAllowListed,
        detail: "amdadlx64.dll".to_owned(),
    };
    f.hub
        .apply(id, AgentMessage::GpuStatus(refused.clone()))
        .unwrap();
    assert_eq!(f.hub.gpu_status(), Some(refused));
}

#[test]
fn facts_replace_the_not_available_items_of_the_inventory() {
    use perfy_model::inventory::{Item, Snapshot};
    use perfy_model::time::Timestamp;
    let base = Snapshot::new(
        Timestamp::from_secs(1),
        vec![
            Item::new("not_available.game_mode", "agent").unwrap(),
            Item::new("not_available.bitlocker", "agent").unwrap(),
            Item::new("cpu.name", "x").unwrap(),
        ],
    )
    .unwrap();
    assert_eq!(merge_facts(base.clone(), None), base);
    let merged = merge_facts(
        base.clone(),
        Some(AgentFacts {
            game_mode: Some(GameMode::On),
            bitlocker: Some(vec![
                Volume {
                    letter: b'C',
                    protection: 1,
                },
                Volume {
                    letter: b'D',
                    protection: 9,
                },
                Volume {
                    letter: b'E',
                    protection: Volume::NOT_READ,
                },
            ]),
            wsl: None,
            displays: None,
            game_bar: None,
        }),
    );
    assert_eq!(merged.get("game_mode"), Some("on"));
    assert_eq!(merged.get("bitlocker.c"), Some("on"));
    assert_eq!(merged.get("bitlocker.d"), Some("code 9"));
    // Item 460: a volume the agent could not read is not known.
    assert_eq!(merged.get("bitlocker.e"), Some("not known"));
    assert_eq!(merged.get("not_available.game_mode"), None);
    assert_eq!(merged.get("not_available.bitlocker"), None);
    assert_eq!(merged.get("cpu.name"), Some("x"));
    assert_eq!(merged.taken_at, base.taken_at);
    // Only the reported family replaces its placeholder.
    let partial = merge_facts(
        base,
        Some(AgentFacts {
            game_mode: Some(GameMode::Off),
            bitlocker: None,
            wsl: None,
            displays: None,
            game_bar: None,
        }),
    );
    assert_eq!(partial.get("game_mode"), Some("off"));
    assert!(partial.get("not_available.bitlocker").is_some());
}

/// Review R462 (F1) of item 460: after the agent reconnects it has no last value of its own, so a volume whose read
/// fails comes as not read; the state carried for it stays, and the inventory writes no `on -> not known -> on`.
#[test]
fn a_volume_not_read_after_a_reconnection_keeps_its_known_state() {
    let volumes = |c: u8, d: u8| AgentFacts {
        bitlocker: Some(vec![
            Volume {
                letter: b'C',
                protection: c,
            },
            Volume {
                letter: b'D',
                protection: d,
            },
        ]),
        ..AgentFacts::default()
    };
    let mut carry = FactsCarry::default();
    let first = carry.merge(placeholders(1), Some(volumes(1, Volume::NOT_READ)));
    assert_eq!(
        (first.get("bitlocker.c"), first.get("bitlocker.d")),
        (Some("on"), Some("not known"))
    );
    let again = carry.merge(placeholders(2), Some(volumes(Volume::NOT_READ, 2)));
    assert_eq!(
        (again.get("bitlocker.c"), again.get("bitlocker.d")),
        (Some("on"), Some("off"))
    );
}

#[test]
fn a_fact_change_calls_the_listener_once() {
    let f = fixture(Some(1));
    let calls = Arc::new(AtomicU64::new(0));
    let c = Arc::clone(&calls);
    f.hub.set_facts_listener(Box::new(move || {
        c.fetch_add(1, Ordering::SeqCst);
    }));
    let id = f.hub.register(identity(1)).unwrap();
    f.hub
        .apply(id, AgentMessage::GameMode(GameMode::On))
        .unwrap();
    f.hub
        .apply(id, AgentMessage::GameMode(GameMode::On))
        .unwrap();
    f.hub
        .apply(id, AgentMessage::InputIdle { idle_ms: 5 })
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    f.hub
        .apply(id, AgentMessage::BitLocker(Vec::new()))
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

/// SG3A-F03: only the console session agent's facts reach the inventory, so only they call the listener.
#[test]
fn facts_of_another_session_do_not_call_the_listener() {
    let f = fixture(Some(1));
    let calls = Arc::new(AtomicU64::new(0));
    let c = Arc::clone(&calls);
    f.hub.set_facts_listener(Box::new(move || {
        c.fetch_add(1, Ordering::SeqCst);
    }));
    let other = f.hub.register(identity(2)).unwrap();
    for mode in [GameMode::On, GameMode::Off, GameMode::On] {
        f.hub.apply(other, AgentMessage::GameMode(mode)).unwrap();
    }
    f.hub
        .apply(other, AgentMessage::BitLocker(Vec::new()))
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let console = f.hub.register(identity(1)).unwrap();
    f.hub
        .apply(console, AgentMessage::GameMode(GameMode::On))
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// SG3A-F03: GPU declarations enumerate D3DKMT at most once a second (an empty declaration never does).
#[test]
fn gpu_declarations_enumerate_d3dkmt_at_most_once_a_second() {
    let qpc = Arc::new(AtomicU64::new(1_000 * FREQ));
    let enumerations = Arc::new(AtomicU64::new(0));
    let hub = {
        let (clock, n) = (Arc::clone(&qpc), Arc::clone(&enumerations));
        AgentHub::with(
            DEFAULT_CONFIGURE,
            Box::new(|| Some(1)),
            Box::new(move || {
                n.fetch_add(1, Ordering::SeqCst);
                Some(Ok(vec![EntityKey::gpu(KNOWN).unwrap()]))
            }),
            Box::new(move || (clock.load(Ordering::SeqCst), FREQ)),
        )
    };
    let id = hub.register(identity(1)).unwrap();
    let gpus = || AgentMessage::Gpus(vec![decl(KNOWN, vec![AgentMetric::Usage])]);
    for _ in 0..100 {
        hub.apply(id, gpus()).unwrap();
        hub.apply(id, AgentMessage::Gpus(Vec::new())).unwrap();
    }
    assert_eq!(enumerations.load(Ordering::SeqCst), 1);
    qpc.fetch_add(FREQ, Ordering::SeqCst);
    hub.apply(id, gpus()).unwrap();
    assert_eq!(enumerations.load(Ordering::SeqCst), 2);
    assert_eq!(hub.gpus().unwrap().1.len(), 1, "the declaration is kept");
}

/// A collector snapshot before the agent's facts: the two placeholders and one fact of the collector.
fn placeholders(secs: i64) -> perfy_model::inventory::Snapshot {
    use perfy_model::inventory::{Item, Snapshot};
    Snapshot::new(
        perfy_model::time::Timestamp::from_secs(secs),
        vec![
            Item::new("not_available.game_mode", "agent").unwrap(),
            Item::new("not_available.bitlocker", "agent").unwrap(),
            Item::new("cpu.name", "x").unwrap(),
        ],
    )
    .unwrap()
}

fn reported(mode: GameMode, volumes: &[(u8, u8)]) -> Option<AgentFacts> {
    Some(AgentFacts {
        game_mode: Some(mode),
        bitlocker: Some(
            volumes
                .iter()
                .map(|&(letter, protection)| Volume { letter, protection })
                .collect(),
        ),
        wsl: None,
        displays: None,
        game_bar: None,
    })
}

/// BC-313 (LUI-08): while the agent is absent (a restart of the agent or the collector), its families keep the
/// last known values, so the stored inventory writes no `on -> (absent) -> on` change events; the next report
/// replaces them, and a family never reported keeps its placeholder.
#[test]
fn the_agents_facts_are_kept_while_it_is_absent() {
    let dir = perfy_testkit::TestDir::new("collector-facts-carry");
    let mut conn =
        perfy_store::db::open(&dir.join("perfy.db"), perfy_store::db::Access::ReadWrite).unwrap();
    let mut carry = FactsCarry::default();
    assert_eq!(carry.merge(placeholders(1), None), placeholders(1));
    let first = carry.merge(
        placeholders(2),
        reported(GameMode::On, &[(b'C', 1), (b'D', 1)]),
    );
    perfy_store::inventory::record(&mut conn, &first).unwrap();
    // The agent restarts: the next snapshot is taken before it reports again.
    let absent = carry.merge(placeholders(3), None);
    assert_eq!(absent.get("game_mode"), Some("on"));
    assert_eq!(absent.get("bitlocker.d"), Some("on"));
    assert_eq!(absent.get("not_available.bitlocker"), None);
    assert_eq!(
        perfy_store::inventory::record(&mut conn, &absent).unwrap(),
        perfy_store::inventory::Recorded::default(),
        "same facts: nothing stored"
    );
    // The collector restarts: the carry comes from the last stored snapshot.
    let mut restarted =
        FactsCarry::from_snapshot(&perfy_store::inventory::latest(&conn).unwrap().unwrap());
    assert_eq!(
        restarted.merge(placeholders(4), None).items(),
        absent.items()
    );
    // A real change is still recorded: Game Mode off, drive D: removed.
    let changed = restarted.merge(placeholders(5), reported(GameMode::Off, &[(b'C', 1)]));
    assert_eq!(changed.get("bitlocker.d"), None);
    assert_eq!(
        perfy_store::inventory::record(&mut conn, &changed)
            .unwrap()
            .changes,
        2
    );
    assert_eq!(
        FactsCarry::from_snapshot(&placeholders(6)),
        FactsCarry::default()
    );
}

/// BC-2926: the agent's providers, one list for both hosts, NVML included (the service's own list lacked it, so an
/// installed Perfy never wrote an NVIDIA GPU's values).
#[test]
fn the_agent_providers_cover_every_agent_source_including_nvml() {
    let hub = Arc::new(AgentHub::new(DEFAULT_CONFIGURE));
    let sources: Vec<String> = providers(&hub)
        .iter()
        .map(|p| p.source().to_owned())
        .collect();
    assert_eq!(sources, ["agent", "kraken", "adlx", "adl", "nvml"]);
}

/// BC-2926: the service and the console host register the agent's providers only through [`providers`]; a host that
/// builds its own list can leave a source out again.
#[test]
fn both_hosts_take_the_agent_providers_from_the_one_list() {
    for (name, src) in [
        ("service.rs", include_str!("service.rs")),
        ("main.rs", include_str!("main.rs")),
    ] {
        assert!(
            src.contains("agent_hub::providers("),
            "{name} does not register agent_hub::providers"
        );
        for own in [
            "GpuProvider::new(",
            "CoolerProvider::new(",
            "SessionProvider::new(",
        ] {
            assert!(!src.contains(own), "{name} builds its own {own}");
        }
    }
}

/// Item 222: the agent's `.wslconfig` state replaces the service's `no user profile`, is kept while the agent is
/// away, and is seeded from a stored snapshot; the service's own value is never carried.
#[test]
fn the_agents_wsl_state_replaces_the_services_no_user_profile() {
    use perfy_model::inventory::{Item, Snapshot};
    use perfy_wire::agent::WslConfig;
    let service = |secs: i64| {
        Snapshot::new(
            perfy_model::time::Timestamp::from_secs(secs),
            vec![
                Item::new("cpu.name", "x").unwrap(),
                Item::new("wsl.config", "no user profile").unwrap(),
            ],
        )
        .unwrap()
    };
    let mut carry = FactsCarry::default();
    assert_eq!(carry.merge(service(1), None), service(1));
    let reported = AgentFacts {
        wsl: Some(WslConfig::Absent),
        displays: None,
        ..AgentFacts::default()
    };
    assert_eq!(reported.families(), ["wsl"]);
    let merged = carry.merge(service(2), Some(reported));
    assert_eq!(merged.get("wsl.config"), Some("absent"));
    // The agent leaves: the last state stays.
    let later = carry.merge(service(3), None);
    assert_eq!(later.get("wsl.config"), Some("absent"));
    // A stored snapshot with the agent's state seeds the carry; one with the service's value does not.
    assert_eq!(
        FactsCarry::from_snapshot(&later)
            .merge(service(4), None)
            .get("wsl.config"),
        Some("absent")
    );
    assert_eq!(
        FactsCarry::from_snapshot(&service(5)).merge(service(6), None),
        service(6)
    );
    let hashed = WslConfig::Present([0xA5; 32]).inventory_value();
    assert!(
        hashed.starts_with("sha256:a5a5") && hashed.len() == 7 + 64,
        "{hashed}"
    );
}

/// Item 223: the agent's connected displays replace the service's list of every monitor the system knows (a
/// generic monitor left from Windows setup counted as a second display on a laptop): the count and the order are
/// the agent's, each display gets its connection and the EDID items of its known monitor; the list is kept while
/// the agent is away and seeded from a stored snapshot; a report of virtual monitors only, or monitors that cannot
/// be read, leaves the service's list.
#[test]
fn the_agents_connected_displays_replace_every_known_monitor() {
    use perfy_model::inventory::{Item, Snapshot};
    use perfy_wire::agent::{ConnectedDisplay, DisplayConnection, MonitorId};
    let service = |secs: i64| {
        Snapshot::new(
            perfy_model::time::Timestamp::from_secs(secs),
            vec![
                Item::new("cpu.name", "x").unwrap(),
                Item::new("display.count", "2").unwrap(),
                Item::new("display.0.edid", "absent").unwrap(),
                Item::new("display.1.edid", "absent").unwrap(),
            ],
        )
        .unwrap()
    };
    let known = || {
        Some(vec![
            perfy_win::display::Monitor {
                instance_id: "DISPLAY\\Default_Monitor\\1&8713bca&0&UID0".to_owned(),
                edid: Ok(None),
            },
            perfy_win::display::Monitor {
                instance_id: "DISPLAY\\LEN40A0\\4&1a2b&0&UID8388688".to_owned(),
                edid: Ok(None),
            },
        ])
    };
    let panel = ConnectedDisplay {
        monitor: Some(MonitorId::new("DISPLAY\\LEN40A0\\4&1A2B&0&UID8388688").unwrap()),
        connection: DisplayConnection::BuiltIn,
        primary: true,
    };
    let virtual_only = AgentFacts {
        displays: Some(vec![ConnectedDisplay {
            monitor: None,
            connection: DisplayConnection::Virtual,
            primary: false,
        }]),
        ..AgentFacts::default()
    };
    let mut carry = FactsCarry::default();
    assert_eq!(virtual_only.families(), Vec::<&str>::new());
    assert_eq!(
        carry.merge_with(service(1), Some(virtual_only), known),
        service(1)
    );
    let reported = AgentFacts {
        displays: Some(vec![panel.clone()]),
        ..AgentFacts::default()
    };
    assert_eq!(reported.families(), ["display"]);
    // No inventory read has enumerated the monitors yet: the service's list stays.
    assert_eq!(
        carry.merge_with(service(2), Some(reported.clone()), || None),
        service(2)
    );
    let merged = carry.merge_with(service(3), Some(reported), known);
    let displays: Vec<(&str, &str)> = merged
        .items()
        .iter()
        .filter(|i| i.key.starts_with("display."))
        .map(|i| (i.key.as_str(), i.value.as_str()))
        .collect();
    assert_eq!(
        displays,
        [
            ("display.0.connection", "built-in"),
            ("display.0.edid", "absent"),
            ("display.count", "1"),
        ]
    );
    // The agent leaves: the connected list stays; a stored snapshot with it seeds the carry, the service's does not.
    let later = carry.merge(service(4), None);
    assert_eq!(later.get("display.count"), Some("1"));
    assert_eq!(
        FactsCarry::from_snapshot(&later)
            .merge(service(5), None)
            .get("display.count"),
        Some("1")
    );
    assert_eq!(
        FactsCarry::from_snapshot(&service(6))
            .merge(service(7), None)
            .get("display.count"),
        Some("2")
    );
}

/// Item 466: the index the agent sends for the display at a position of its `Displays` report
/// (`perfy_wire::agent::inventory_index`) names that display's facts in the inventory the collector writes from the
/// same report: `display.<index>.connection` is that display's connection, with a virtual display before it (left out
/// of the inventory) and with one listed first as the primary.
#[test]
fn the_agents_display_index_names_that_displays_inventory_facts() {
    use perfy_wire::agent::{ConnectedDisplay, DisplayConnection, MonitorId, inventory_index};
    let display = |n: u8, connection, primary| ConnectedDisplay {
        monitor: Some(MonitorId::new(&format!("DISPLAY\\ABC1234\\4&1A2B&0&UID{n}")).unwrap()),
        connection,
        primary,
    };
    for report in [
        vec![
            display(1, DisplayConnection::DisplayPort, true),
            display(2, DisplayConnection::Virtual, false),
            display(3, DisplayConnection::Hdmi, false),
            display(4, DisplayConnection::BuiltIn, false),
        ],
        vec![
            display(1, DisplayConnection::Virtual, true),
            display(2, DisplayConnection::Hdmi, false),
            display(3, DisplayConnection::DisplayPort, false),
        ],
    ] {
        let items =
            perfy_collect::inventory::connected_display_items(&connected_monitors(&report), &[])
                .unwrap();
        let fact = |key: String| items.iter().find(|i| i.key == key).map(|i| i.value.clone());
        let mut named = 0;
        for (position, shown) in report.iter().enumerate() {
            match inventory_index(&report, position) {
                Some(index) => {
                    assert_eq!(
                        fact(format!("display.{index}.connection")).as_deref(),
                        Some(shown.connection.inventory_value()),
                        "{report:?} at {position}"
                    );
                    named += 1;
                }
                None => assert_eq!(shown.connection, DisplayConnection::Virtual),
            }
        }
        assert_eq!(
            fact("display.count".to_owned()),
            Some(named.to_string()),
            "every listed display is named once"
        );
    }
}

/// Item 448: while every monitor is in standby (DisplayPort's deep standby takes it out of Windows' list), the
/// agent's connected display matches no monitor the system lists, or the service lists none: the last display
/// facts stay, also after a restart of the collector, so a standby stores no `Display ... removed` and `added` pair;
/// a display listed again with other facts replaces them.
#[test]
fn a_monitor_in_standby_keeps_the_last_display_facts() {
    use perfy_model::inventory::{Item, Snapshot};
    use perfy_wire::agent::{ConnectedDisplay, DisplayConnection, MonitorId};
    let dir = perfy_testkit::TestDir::new("collector-display-standby");
    let mut conn =
        perfy_store::db::open(&dir.join("perfy.db"), perfy_store::db::Access::ReadWrite).unwrap();
    let mut record = |s: &Snapshot| perfy_store::inventory::record(&mut conn, s).unwrap();
    let service = |secs: i64, count: usize| {
        let mut items = vec![
            Item::new("cpu.name", "x").unwrap(),
            Item::new("display.count", &count.to_string()).unwrap(),
        ];
        items.extend((0..count).map(|i| Item::new(&format!("display.{i}.edid"), "1.4").unwrap()));
        Snapshot::new(perfy_model::time::Timestamp::from_secs(secs), items).unwrap()
    };
    let id = r"DISPLAY\ABC1234\5&1a2b&0&UID4352";
    let listed = || {
        Some(vec![perfy_win::display::Monitor {
            instance_id: id.to_owned(),
            edid: Ok(None),
        }])
    };
    let connected = |monitor: Option<&str>, connection| AgentFacts {
        displays: Some(vec![ConnectedDisplay {
            monitor: monitor.map(|m| MonitorId::new(&m.to_ascii_uppercase()).unwrap()),
            connection,
            primary: true,
        }]),
        ..AgentFacts::default()
    };
    let port = DisplayConnection::DisplayPort;

    // The agent's path: the display is matched, then its monitor leaves the list or loses its id.
    let mut carry = FactsCarry::default();
    let awake = carry.merge_with(service(1, 1), Some(connected(Some(id), port)), listed);
    assert_eq!(awake.get("display.0.edid"), Some("absent"));
    assert!(record(&awake).stored);
    let asleep = carry.merge_with(service(2, 0), Some(connected(Some(id), port)), || {
        Some(Vec::new())
    });
    assert_eq!(asleep.items(), awake.items(), "no monitor listed");
    let unnamed = carry.merge_with(service(3, 1), Some(connected(None, port)), listed);
    assert_eq!(
        unnamed.items(),
        awake.items(),
        "a display without its monitor"
    );
    assert_eq!(record(&asleep), perfy_store::inventory::Recorded::default());

    // The service's own list, the agent's never known: a listing of no display keeps the last one, also when the
    // carry comes from the stored snapshot after a restart.
    let mut own = FactsCarry::default();
    assert_eq!(own.merge(service(4, 1), None), service(4, 1));
    assert_eq!(
        own.merge(service(5, 0), None).items(),
        service(5, 1).items()
    );
    let restarted = || FactsCarry::from_snapshot(&service(6, 1));
    assert_eq!(
        restarted().merge(service(7, 0), None).items(),
        service(7, 1).items()
    );
    assert_eq!(restarted().merge(service(8, 2), None), service(8, 2));

    // Another display: its facts replace the last ones and are recorded.
    let other = r"DISPLAY\DEF5678\5&3c4d&0&UID4353";
    let replaced = carry.merge_with(
        service(9, 1),
        Some(connected(Some(other), DisplayConnection::Hdmi)),
        || {
            Some(vec![perfy_win::display::Monitor {
                instance_id: other.to_owned(),
                edid: Ok(None),
            }])
        },
    );
    assert_eq!(replaced.get("display.0.connection"), Some("HDMI"));
    assert_eq!(record(&replaced).changes, 1);
}

/// Item 395: the agent's Xbox Game Bar state becomes `game_bar` (`present`, `absent`, `unknown`), a change calls the
/// listener once, the last state is kept while the agent is away and seeded from a stored snapshot; without the
/// agent's report the snapshot has no `game_bar` (the service writes none).
#[test]
fn the_agents_game_bar_state_is_the_game_bar_key() {
    use perfy_model::inventory::{Item, Snapshot};
    let service = |secs: i64| {
        Snapshot::new(
            perfy_model::time::Timestamp::from_secs(secs),
            vec![Item::new("cpu.name", "x").unwrap()],
        )
        .unwrap()
    };
    let f = fixture(Some(1));
    let calls = Arc::new(AtomicU64::new(0));
    let c = Arc::clone(&calls);
    f.hub.set_facts_listener(Box::new(move || {
        c.fetch_add(1, Ordering::SeqCst);
    }));
    let id = f.hub.register(identity(1)).unwrap();
    assert_eq!(f.hub.facts().and_then(|a| a.game_bar), None);
    for _ in 0..2 {
        f.hub
            .apply(id, AgentMessage::GameBar(GameBar::NotInstalled))
            .unwrap();
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1, "one change, one call");
    let facts = f.hub.facts().unwrap();
    assert_eq!(facts.families(), ["game_bar"]);
    let mut carry = FactsCarry::default();
    assert_eq!(
        carry.merge(service(1), None),
        service(1),
        "no report: no key"
    );
    let merged = carry.merge(service(2), Some(facts));
    assert_eq!(merged.get("game_bar"), Some("absent"));
    // The agent leaves: the last state stays, and a stored snapshot seeds it.
    let later = carry.merge(service(3), None);
    assert_eq!(later.get("game_bar"), Some("absent"));
    assert_eq!(
        FactsCarry::from_snapshot(&later)
            .merge(service(4), None)
            .get("game_bar"),
        Some("absent")
    );
    f.hub
        .apply(id, AgentMessage::GameBar(GameBar::Unknown))
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        carry.merge(service(5), f.hub.facts()).get("game_bar"),
        Some("unknown"),
        "a failed query replaces the last state"
    );
    f.hub
        .apply(id, AgentMessage::GameBar(GameBar::Installed))
        .unwrap();
    assert_eq!(
        carry.merge(service(6), f.hub.facts()).get("game_bar"),
        Some("present")
    );
}

// --- declarations judged through the settle gate (item 261, BC-784) -------------------------------------------

/// What one scripted D3DKMT enumeration answers through the settle gate.
#[derive(Clone)]
enum Listing {
    /// A settle time runs: nothing was called.
    Postponed,
    Failed,
    Listed(Vec<&'static str>),
}

/// A hub of console session 1 whose enumerations answer `listings` in order (failed once the script is over), its
/// clock and the count of enumerations asked for.
struct Scripted {
    hub: AgentHub,
    qpc: Arc<AtomicU64>,
    asked: Arc<AtomicU64>,
}

fn scripted(listings: Vec<Listing>) -> Scripted {
    let qpc = Arc::new(AtomicU64::new(1_000 * FREQ));
    let asked = Arc::new(AtomicU64::new(0));
    let script = std::sync::Mutex::new(std::collections::VecDeque::from(listings));
    let (clock, n) = (Arc::clone(&qpc), Arc::clone(&asked));
    let hub = AgentHub::with(
        DEFAULT_CONFIGURE,
        Box::new(|| Some(1)),
        Box::new(move || {
            n.fetch_add(1, Ordering::SeqCst);
            match script
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Listing::Failed)
            {
                Listing::Postponed => None,
                Listing::Failed => Some(Err(perfy_win::Error::Timeout { api: "scripted" })),
                Listing::Listed(gpus) => Some(Ok(gpus
                    .into_iter()
                    .map(|g| EntityKey::gpu(g).unwrap())
                    .collect())),
            }
        }),
        Box::new(move || (clock.load(Ordering::SeqCst), FREQ)),
    );
    Scripted { hub, qpc, asked }
}

impl Scripted {
    /// Registers the agent of `session` and applies its declaration of `instances` (usage only).
    fn declare(&self, session: u32, instances: &[&str]) -> AgentId {
        let id = self.hub.register(identity(session)).unwrap();
        self.redeclare(id, instances);
        id
    }

    fn redeclare(&self, id: AgentId, instances: &[&str]) {
        let decls = instances
            .iter()
            .map(|i| decl(i, vec![AgentMetric::Usage]))
            .collect();
        self.hub.apply(id, AgentMessage::Gpus(decls)).unwrap();
    }

    /// One second later, a message of agent `id` that is no declaration.
    fn next_second(&self, id: AgentId) {
        self.qpc.fetch_add(FREQ, Ordering::SeqCst);
        self.hub.apply(id, AgentMessage::Heartbeat).unwrap();
    }

    /// The accepted GPUs of the console agent and its count of unknown GPUs.
    fn accepted(&self, id: AgentId) -> (Vec<EntityKey>, u64) {
        let gpus = self.hub.gpus().map(|(_, g)| g).unwrap_or_default();
        (
            gpus.into_iter().map(|g| g.entity).collect(),
            self.hub.counters_of(id).unwrap().unknown_gpus,
        )
    }
}

/// The accepted GPUs and unknown count right after the declaration of the known GPU and one second later, after a
/// first enumeration answered `first` and the next one listed the GPU.
fn after_a_first_enumeration_that(first: Listing) -> [(Vec<EntityKey>, u64); 2] {
    let s = scripted(vec![first, Listing::Listed(vec![KNOWN])]);
    let id = s.declare(1, &[KNOWN]);
    let before = s.accepted(id);
    s.next_second(id);
    [before, s.accepted(id)]
}

#[test]
fn a_failed_enumeration_never_makes_a_declared_gpu_unknown_and_it_is_judged_again() {
    assert_eq!(
        after_a_first_enumeration_that(Listing::Failed),
        [(Vec::new(), 0), (vec![known()], 0)]
    );
}

#[test]
fn a_postponed_enumeration_never_makes_a_declared_gpu_unknown_and_it_is_judged_again() {
    assert_eq!(
        after_a_first_enumeration_that(Listing::Postponed),
        [(Vec::new(), 0), (vec![known()], 0)]
    );
}

/// An enumeration that succeeds and lists no GPU judges: the declared GPU is unknown, counted once, and not asked
/// about again.
#[test]
fn a_listing_without_a_gpu_makes_a_declared_gpu_unknown_for_good() {
    let s = scripted(vec![
        Listing::Listed(Vec::new()),
        Listing::Listed(vec![KNOWN]),
    ]);
    let id = s.declare(1, &[KNOWN]);
    for _ in 0..3 {
        s.next_second(id);
    }
    assert_eq!(
        (s.accepted(id), s.asked.load(Ordering::SeqCst)),
        ((Vec::new(), 1), 1)
    );
}

/// SG3A: a GPU D3DKMT does not list is refused and counted once an enumeration made for the declaration succeeds,
/// never before.
#[test]
fn a_gpu_d3dkmt_does_not_list_stays_refused_and_is_counted_once_judged() {
    let s = scripted(vec![Listing::Failed, Listing::Listed(vec![KNOWN])]);
    let id = s.declare(1, &[OTHER, KNOWN]);
    let before = s.accepted(id);
    s.next_second(id);
    s.next_second(id);
    assert_eq!(
        [before, s.accepted(id)],
        [(Vec::new(), 0), (vec![known()], 1)]
    );
}

/// While an enumeration cannot be had, the last one that succeeded answers: its GPUs are kept at once, the others
/// wait without being counted and are judged at the next message once an enumeration succeeds.
#[test]
fn the_last_listing_answers_while_an_enumeration_fails() {
    let s = scripted(vec![
        Listing::Listed(vec![KNOWN]),
        Listing::Failed,
        Listing::Listed(vec![KNOWN, OTHER]),
    ]);
    let id = s.declare(1, &[KNOWN]);
    s.qpc.fetch_add(2 * FREQ, Ordering::SeqCst);
    s.redeclare(id, &[KNOWN, OTHER]);
    let during = s.accepted(id);
    s.next_second(id);
    let other = EntityKey::gpu(OTHER).unwrap();
    assert_eq!(
        [during, s.accepted(id)],
        [(vec![known()], 0), (vec![known(), other], 0)]
    );
}

/// SG3A: a GPU accepted from an older listing while no enumeration could be made is accepted for now only. When
/// the first enumeration made since no longer lists it (it was removed meanwhile), it is withdrawn and counted; it
/// stayed accepted for the whole connection when every declared GPU was on the older listing.
#[test]
fn a_gpu_accepted_from_an_older_listing_is_withdrawn_when_the_next_one_lacks_it() {
    let s = scripted(vec![
        Listing::Listed(vec![KNOWN]),
        Listing::Failed,
        Listing::Listed(Vec::new()),
    ]);
    let id = s.declare(1, &[KNOWN]);
    s.qpc.fetch_add(2 * FREQ, Ordering::SeqCst);
    s.redeclare(id, &[KNOWN]);
    let during = s.accepted(id);
    s.next_second(id);
    assert_eq!(
        [during, s.accepted(id)],
        [(vec![known()], 0), (Vec::new(), 1)]
    );
}

/// Review R2 L3: values of a GPU accepted for now that the judgement of the same message withdraws are refused and
/// counted, never stored.
#[test]
fn values_of_a_gpu_withdrawn_by_the_judgement_of_the_same_message_are_rejected() {
    let s = scripted(vec![
        Listing::Listed(vec![KNOWN]),
        Listing::Failed,
        Listing::Listed(Vec::new()),
    ]);
    let id = s.declare(1, &[KNOWN]);
    s.qpc.fetch_add(2 * FREQ, Ordering::SeqCst);
    s.redeclare(id, &[KNOWN]);
    let now = s.qpc.fetch_add(FREQ, Ordering::SeqCst) + FREQ;
    s.hub
        .apply(id, samples(now, &[(0, AgentMetric::Usage, 0.5)]))
        .unwrap();
    assert_eq!(
        (
            s.hub.reading(&known(), AgentMetric::Usage),
            s.hub.counters_of(id).unwrap().rejected,
            s.accepted(id)
        ),
        (None, 1, (Vec::new(), 1))
    );
}

/// Review R2 L3: a GPU accepted for now that the next listing confirms keeps its generation and its readings, and is
/// not counted.
#[test]
fn a_gpu_accepted_for_now_and_confirmed_keeps_its_generation_and_readings() {
    let s = scripted(vec![
        Listing::Listed(vec![KNOWN]),
        Listing::Failed,
        Listing::Listed(vec![KNOWN]),
    ]);
    let id = s.declare(1, &[KNOWN]);
    s.qpc.fetch_add(2 * FREQ, Ordering::SeqCst);
    s.redeclare(id, &[KNOWN]);
    let now = s.qpc.load(Ordering::SeqCst);
    s.hub
        .apply(id, samples(now, &[(0, AgentMetric::Usage, 0.5)]))
        .unwrap();
    let generation = s.hub.gpus().map(|(g, _)| g);
    s.next_second(id);
    assert_eq!(
        (
            s.hub.gpus().map(|(g, _)| g),
            s.hub.reading(&known(), AgentMetric::Usage).map(|r| r.value),
            s.accepted(id)
        ),
        (generation, Some(0.5), (vec![known()], 0))
    );
}

// --- the acceptance for now lasts at most a settle time (review R2 L2, DEC-241) -----------------------------------

/// [`PROVISIONAL_MAX`] in seconds of the scripted clock.
fn bound_s() -> usize {
    usize::try_from(PROVISIONAL_MAX.as_secs()).unwrap()
}

/// A hub whose first enumeration lists the known GPU, the next `failed` ones fail and the following ones answer
/// `then` (failed once the script is over), and its agent of session 1 that declared the known GPU at the first one
/// and again 2 s later, when the second one failed: the GPU is accepted for now from the first listing.
fn accepted_for_now(failed: usize, then: Vec<Listing>) -> (Scripted, AgentId) {
    let mut listings = vec![Listing::Listed(vec![KNOWN])];
    listings.extend(std::iter::repeat_n(Listing::Failed, failed));
    listings.extend(then);
    let s = scripted(listings);
    let id = s.declare(1, &[KNOWN]);
    s.qpc.fetch_add(2 * FREQ, Ordering::SeqCst);
    s.redeclare(id, &[KNOWN]);
    (s, id)
}

/// While every enumeration fails, a GPU accepted for now from an older listing stays accepted until the longest
/// settle time has passed, then is withdrawn without being counted (it stayed accepted for the whole connection).
#[test]
fn a_gpu_accepted_for_now_is_withdrawn_uncounted_after_the_longest_settle_time() {
    let (s, id) = accepted_for_now(0, Vec::new());
    for _ in 0..bound_s() {
        s.next_second(id);
    }
    let at_the_bound = s.accepted(id);
    s.next_second(id);
    assert_eq!(
        [at_the_bound, s.accepted(id)],
        [(vec![known()], 0), (Vec::new(), 0)]
    );
}

/// The withdrawal is a new generation, the GPU's readings go with it and its later values are refused and counted.
#[test]
fn a_withdrawn_gpu_accepted_for_now_loses_its_readings_and_values() {
    let (s, id) = accepted_for_now(0, Vec::new());
    let now = s.qpc.load(Ordering::SeqCst);
    s.hub
        .apply(id, samples(now, &[(0, AgentMetric::Usage, 0.5)]))
        .unwrap();
    let generation = s.hub.gpus().map(|(g, _)| g);
    for _ in 0..=bound_s() {
        s.next_second(id);
    }
    let now = s.qpc.load(Ordering::SeqCst);
    s.hub
        .apply(id, samples(now, &[(0, AgentMetric::Usage, 0.6)]))
        .unwrap();
    assert_eq!(
        (
            s.hub.gpus().map(|(g, _)| g) != generation,
            s.hub.reading(&known(), AgentMetric::Usage),
            s.hub.counters_of(id).unwrap().rejected
        ),
        (true, None, 1)
    );
}

/// Review R2-b finding 3: the bound covers the longest settle time, the failing call and the hub's next attempt. A
/// GPU accepted for now stays accepted, in one generation, while the gate stays closed after a failure (each
/// enumeration postponed) until the first enumeration after the longest settle time confirms it; it was withdrawn
/// one second before that enumeration and accepted again by it.
#[test]
fn a_gpu_accepted_for_now_stays_until_the_gate_opens_after_the_longest_settle_time() {
    use perfy_collect::providers::gpu_settle::{CAP, SLOW_INVENTORY};
    let closed = usize::try_from(CAP.as_secs() + SLOW_INVENTORY.as_secs()).unwrap();
    let mut then = vec![Listing::Postponed; closed];
    then.push(Listing::Listed(vec![KNOWN]));
    let (s, id) = accepted_for_now(1, then);
    let mut seen = Vec::new();
    for _ in 0..=closed {
        s.next_second(id);
        seen.push((s.hub.gpus().map(|(g, _)| g), s.accepted(id)));
    }
    seen.dedup();
    assert_eq!(seen.len(), 1, "{seen:?}");
}

// --- the window of the acceptance for now is the hub's (review R2-b finding 1) ------------------------------------

/// Declaring again does not restart the window: an agent that declares the GPU every 59 s, with values in between,
/// has it accepted for now only during the first window after the enumerations started failing.
#[test]
fn declaring_again_does_not_restart_the_acceptance_for_now() {
    let (s, id) = accepted_for_now(0, Vec::new());
    let mut accepted_at = Vec::new();
    for second in 1..=300_u64 {
        let now = s.qpc.fetch_add(FREQ, Ordering::SeqCst) + FREQ;
        if second % 59 == 0 {
            s.redeclare(id, &[KNOWN]);
        } else {
            s.hub
                .apply(id, samples(now, &[(0, AgentMetric::Usage, 0.5)]))
                .unwrap();
        }
        if !s.accepted(id).0.is_empty() {
            accepted_at.push(second);
        }
    }
    let bound = u64::try_from(bound_s()).unwrap();
    assert_eq!(accepted_at, (1..=bound).collect::<Vec<_>>());
}

/// A connection made after the window accepts nothing for now: its declaration waits for an enumeration.
#[test]
fn a_reconnection_after_the_window_accepts_nothing_for_now() {
    let (s, id) = accepted_for_now(0, Vec::new());
    let bound = u64::try_from(bound_s()).unwrap();
    s.qpc.fetch_add((bound + 1) * FREQ, Ordering::SeqCst);
    s.hub.unregister(id);
    let again = s.declare(1, &[KNOWN]);
    assert_eq!(s.accepted(again), (Vec::new(), 0));
}

/// An enumeration that succeeds ends the failing episode, and a later failure starts a new window.
#[test]
fn a_successful_enumeration_ends_the_window_and_a_later_failure_starts_a_new_one() {
    let (s, id) = accepted_for_now(2, vec![Listing::Listed(vec![KNOWN])]);
    let bound = u64::try_from(bound_s()).unwrap();
    s.qpc.fetch_add(bound * FREQ, Ordering::SeqCst);
    s.next_second(id);
    let withdrawn = s.accepted(id);
    s.next_second(id);
    let listed = s.accepted(id);
    s.qpc.fetch_add(2 * FREQ, Ordering::SeqCst);
    s.redeclare(id, &[KNOWN]);
    let failing_again = s.accepted(id);
    for _ in 0..bound {
        s.next_second(id);
    }
    let at_the_bound = s.accepted(id);
    s.next_second(id);
    assert_eq!(
        [
            withdrawn,
            listed,
            failing_again,
            at_the_bound,
            s.accepted(id)
        ],
        [
            (Vec::new(), 0),
            (vec![known()], 0),
            (vec![known()], 0),
            (vec![known()], 0),
            (Vec::new(), 0)
        ]
    );
}

/// The window is the hub's: a failure met by one agent's declaration bounds the acceptance for now of another
/// agent's later declaration.
#[test]
fn two_agents_share_the_window_of_the_acceptance_for_now() {
    let s = scripted(vec![Listing::Listed(vec![KNOWN])]);
    let console = s.hub.register(identity(1)).unwrap();
    let other = s.declare(2, &[KNOWN]);
    s.qpc.fetch_add(2 * FREQ, Ordering::SeqCst);
    s.redeclare(other, &[KNOWN]);
    s.qpc.fetch_add(30 * FREQ, Ordering::SeqCst);
    s.redeclare(console, &[KNOWN]);
    let within = s.accepted(console);
    let bound = u64::try_from(bound_s()).unwrap();
    s.qpc.fetch_add((bound - 30) * FREQ, Ordering::SeqCst);
    s.next_second(console);
    assert_eq!(
        [within, s.accepted(console)],
        [(vec![known()], 0), (Vec::new(), 0)]
    );
}

/// After the withdrawal the declaration keeps waiting: the first enumeration that succeeds and lists the GPU
/// accepts it again, without counting anything.
#[test]
fn a_listing_after_the_withdrawal_that_has_the_gpu_accepts_it_again() {
    let (s, id) = accepted_for_now(bound_s() + 2, vec![Listing::Listed(vec![KNOWN])]);
    for _ in 0..=bound_s() {
        s.next_second(id);
    }
    let withdrawn = s.accepted(id);
    s.next_second(id);
    assert_eq!(
        [withdrawn, s.accepted(id)],
        [(Vec::new(), 0), (vec![known()], 0)]
    );
}

/// A listing after the withdrawal that lacks the GPU makes it unknown, counted once.
#[test]
fn a_listing_after_the_withdrawal_that_lacks_the_gpu_counts_it_once() {
    let (s, id) = accepted_for_now(bound_s() + 2, vec![Listing::Listed(Vec::new())]);
    for _ in 0..bound_s() + 4 {
        s.next_second(id);
    }
    assert_eq!(s.accepted(id), (Vec::new(), 1));
}

/// A declaration waiting for its judgement asks D3DKMT at most once a second, whatever the agent sends (SG3A-F03).
#[test]
fn a_waiting_declaration_asks_at_most_once_a_second() {
    let s = scripted(vec![Listing::Failed, Listing::Failed, Listing::Failed]);
    let id = s.declare(1, &[KNOWN]);
    for _ in 0..50 {
        s.hub.apply(id, AgentMessage::Heartbeat).unwrap();
        s.hub.apply(id, samples(1_000 * FREQ, &[])).unwrap();
    }
    assert_eq!(s.asked.load(Ordering::SeqCst), 1);
    s.next_second(id);
    assert_eq!(s.asked.load(Ordering::SeqCst), 2);
}

/// The waiting declaration of one agent leaves its other messages and the other agents alone: its facts apply, and
/// another agent's messages ask nothing of D3DKMT.
#[test]
fn a_waiting_declaration_leaves_the_other_messages_and_agents_alone() {
    let s = scripted(vec![Listing::Failed, Listing::Listed(vec![KNOWN])]);
    let id = s.declare(1, &[KNOWN]);
    let other = s.hub.register(identity(2)).unwrap();
    s.qpc.fetch_add(FREQ, Ordering::SeqCst);
    s.hub.apply(other, AgentMessage::Heartbeat).unwrap();
    s.hub
        .apply(id, AgentMessage::GameMode(GameMode::On))
        .unwrap();
    let game_mode = s.hub.session_values().and_then(|v| v.game_mode);
    assert_eq!(
        (game_mode, s.accepted(id), s.asked.load(Ordering::SeqCst)),
        (Some(GameMode::On), (vec![known()], 0), 2)
    );
}
