//! LC-06: the Advice evaluation reads the facts a user fixes in Windows again (the power plan, the V-Cache service,
//! the pagefile, the machine PATH, and the console agent's Game Mode and BitLocker facts) instead of taking them
//! from the hourly inventory snapshot, so that "Refresh advice" after a fix shows the fix. Not `.wslconfig`
//! (N3L-F07): the service's account has no user profile, so the file is only as current as the inventory snapshot
//! (`no user profile` in the service; the console host's snapshots read the invoking user's file). When they
//! differ from the stored snapshot, the facts read again are also handed to the writer, which stores them onto its
//! latest snapshot (N3L-F05: every other fact comes from that snapshot, not from the one this evaluation read, which
//! the inventory thread may have replaced meanwhile), with their change events. They are queued without waiting
//! (N3L-F04): with the writer's queue full, they are not stored and the evaluation uses them all the same.
//! N3L-F02: the refresh stores at most one reading per [`Limits::store_every`] (the inventory thread's
//! `FACTS_INTERVAL`, 10 minutes, as for the agent's facts, SG3AR-F02); a change read within it is used by the
//! evaluation but stored only by the next allowed reading or the inventory thread's next snapshot, so a fact that
//! flaps stores no more than the inventory thread would. Item 254: the evaluations run on request and on change, no
//! longer every 10 minutes, so the Advice worker also calls the refresh every 10 minutes without an evaluation
//! (`ipc::advice_bg::FactsWatch`): the store gets the facts read again at the pace it did.
//!
//! The reading runs on a thread of its own and is waited for at most [`READ_WAIT`]: a source that hangs (a PATH
//! folder on a dead network share) costs the evaluation that time, then the stored snapshot is used (AGENTS.md
//! section 15). N3L-F01: at most one reading runs at a time; while a reading that did not end in time still runs,
//! an evaluation does not start another one and uses the stored snapshot, and its Inputs paragraph says so. The
//! reading still running is counted in the service stop's threads left running ([`Refresh::running`]).
//!
//! While recording is stopped from Settings (#88, DEC-184) nothing is read and nothing is stored: the evaluation uses
//! the stored snapshot, and its Inputs paragraph says the facts were not read again because recording is stopped.

use crate::advice_cmd::{Refresh, Refreshed};
use crate::agent_hub::{AgentHub, FactsCarry};
use crate::settings_control::RecordingSwitch;
use perfy_model::inventory::{READ_FAMILIES, Snapshot};
use perfy_model::log::Logger;
use perfy_model::time::{Clock, QpcInstant, Timestamp, qpc_micros_between};
use perfy_store::inventory::FamiliesReading;
use perfy_store::writer_thread::FrameSender;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Why the facts were not read again while recording is stopped (the Inputs paragraph: "the facts a user fixes were
/// not read again (...)").
pub const RECORDING_STOPPED: &str = "recording is stopped in Settings";

/// The longest an evaluation waits for the fresh reading.
pub const READ_WAIT: Duration = Duration::from_secs(4);

/// The bounds of the refresh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The longest an evaluation waits for the reading.
    pub wait: Duration,
    /// The shortest time, on the monotonic clock, between two readings that the refresh stores (N3L-F02).
    pub store_every: Duration,
}

/// The service's bounds: [`READ_WAIT`], and the inventory thread's interval for snapshots that facts trigger.
pub const LIMITS: Limits = Limits {
    wait: READ_WAIT,
    store_every: perfy_collect::inventory::FACTS_INTERVAL,
};

/// Reads the volatile facts into the previous snapshot, taken at the given time.
pub type Read = Arc<dyn Fn(&Snapshot, Timestamp) -> Snapshot + Send + Sync>;

/// The production reader: [`perfy_collect::inventory::refresh_volatile`].
pub fn live_read() -> Read {
    Arc::new(perfy_collect::inventory::refresh_volatile)
}

/// The start of the reading that runs, if one does (N3L-F01).
type Running = Arc<Mutex<Option<Timestamp>>>;

fn lock(running: &Running) -> MutexGuard<'_, Option<Timestamp>> {
    running.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Clears the running reading when the reading thread ends it, returns, or panics.
struct Ends(Running);

impl Drop for Ends {
    fn drop(&mut self) {
        *lock(&self.0) = None;
    }
}

/// The refresh the Advice evaluations use: `read` on its own thread (one at a time), the agent's facts merged, the
/// result sent to the writer (`store`, when there is one).
pub struct Refresher {
    read: Read,
    agents: Option<Arc<AgentHub>>,
    store: Option<FrameSender>,
    clock: Arc<dyn Clock>,
    limits: Limits,
    log: Arc<Logger>,
    running: Running,
    /// When the refresh last queued a reading for the store (N3L-F02).
    stored: Mutex<Option<QpcInstant>>,
    /// Whether recording is stopped from Settings (#88, S6-R2): nothing is read or stored meanwhile.
    recording: RecordingSwitch,
}

/// The service's [`Refresher`].
pub fn make(
    read: Read,
    agents: Option<Arc<AgentHub>>,
    store: Option<FrameSender>,
    clock: Arc<dyn Clock>,
    limits: Limits,
    log: Arc<Logger>,
    recording: RecordingSwitch,
) -> Arc<Refresher> {
    Arc::new(Refresher {
        read,
        agents,
        store,
        clock,
        limits,
        log,
        running: Arc::default(),
        stored: Mutex::new(None),
        recording,
    })
}

impl Refresher {
    /// Reads the volatile facts on a thread of its own and waits at most `wait` for them; `Err`: why the stored
    /// snapshot is used.
    fn read_once(&self, previous: &Snapshot) -> Result<Snapshot, String> {
        let at = self.clock.now_utc();
        {
            let mut running = lock(&self.running);
            if let Some(since) = *running {
                return Err(format!(
                    "the reading started at {} still runs",
                    crate::format::utc(since)
                ));
            }
            *running = Some(at);
        }
        let ends = Ends(Arc::clone(&self.running));
        let (tx, rx) = mpsc::channel();
        let (read, prev, log) = (
            Arc::clone(&self.read),
            previous.clone(),
            Arc::clone(&self.log),
        );
        let spawned = std::thread::Builder::new()
            .name("perfy-advice-refresh".to_owned())
            .spawn(move || {
                let start = Instant::now();
                // A panic ends the thread without an answer (the stored snapshot is used); `ends` clears the
                // running reading then too.
                let fresh = read(&prev, at);
                // Cleared before the answer, so the next evaluation can read again as soon as this one has it.
                drop(ends);
                if tx.send(fresh).is_err() {
                    log.info(
                        "advice",
                        &format!(
                            "the inventory reading for the advice ended after {:.1} s, past its wait; the next \
                             evaluation reads again",
                            start.elapsed().as_secs_f64()
                        ),
                    );
                }
            });
        if let Err(e) = spawned {
            return Err(format!("the reading did not start: {e}"));
        }
        let wait = self.limits.wait;
        match rx.recv_timeout(wait) {
            Ok(fresh) => Ok(fresh),
            Err(RecvTimeoutError::Timeout) => {
                self.log.warn(
                    "advice",
                    &format!(
                        "the inventory reading for the advice did not end within {} s; evaluations use the stored \
                         snapshot until it ends",
                        wait.as_secs_f64()
                    ),
                );
                Err(format!(
                    "the reading did not end within {} s",
                    wait.as_secs_f64()
                ))
            }
            Err(RecvTimeoutError::Disconnected) => Err("the reading failed".to_owned()),
        }
    }

    /// Queues `reading` for the store when the last reading queued is at least [`Limits::store_every`] old on the
    /// monotonic clock (N3L-F02), without waiting (N3L-F04); a reading not queued is not stored.
    fn store_paced(&self, store: &FrameSender, reading: FamiliesReading) {
        let now = self.clock.now_qpc();
        let every = i64::try_from(self.limits.store_every.as_micros()).unwrap_or(i64::MAX);
        let mut last = self.stored.lock().unwrap_or_else(PoisonError::into_inner);
        let due =
            last.is_none_or(|t| qpc_micros_between(t, now, self.clock.qpc_frequency()) >= every);
        if due && store.try_inventory_families(reading).is_ok() {
            *last = Some(now);
        }
    }
}

impl Refresh for Refresher {
    fn refresh(&self, previous: &Snapshot) -> Refreshed {
        // #88 (DEC-184, S6-R2): while recording is stopped the machine is not read and nothing is stored; the
        // evaluation uses the stored snapshot.
        if self.recording.stopped() {
            return Refreshed::Stored(RECORDING_STOPPED.to_owned());
        }
        let fresh = match self.read_once(previous) {
            Ok(fresh) => fresh,
            Err(why) => return Refreshed::Stored(why),
        };
        let reported = self.agents.as_ref().and_then(|hub| hub.facts());
        // The families this reading holds: the collector's own, and the agent's that it reported now (a family
        // carried from the stored snapshot is left to the writer's latest snapshot).
        let mut families = READ_FAMILIES.to_vec();
        families.extend(reported.as_ref().map(|f| f.families()).unwrap_or_default());
        let fresh = match &self.agents {
            Some(_) => FactsCarry::from_snapshot(previous).merge(fresh, reported),
            None => fresh,
        };
        // N3L-F02, N3L-F04: paced and queued without waiting; a reading not stored is still the evaluation's.
        if let Some(store) = &self.store
            && !fresh.same_facts(previous)
        {
            self.store_paced(
                store,
                FamiliesReading {
                    families,
                    reading: fresh.clone(),
                },
            );
        }
        Refreshed::Fresh(fresh)
    }

    fn running(&self) -> usize {
        usize::from(lock(&self.running).is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_analyze::advice::{Check, RuleId, State};
    use perfy_model::inventory::Item;
    use perfy_model::time::ManualClock;
    use perfy_store::db::{Access, open};
    use perfy_store::view::StoreView;
    use perfy_store::writer::{StagePolicy, Writer};
    use perfy_testkit::TestDir;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// 2026-10-15T18:04:00Z: the stored snapshot; the evaluation runs at 18:30.
    const STORED: i64 = 1_792_087_200 + 4 * 60;
    const NOW: i64 = STORED + 26 * 60;

    fn x3d(service: &str) -> Vec<Item> {
        [
            ("cpu.name", "AMD Ryzen 9 9950X3D 16-Core Processor"),
            ("power.plan", "Balanced"),
            ("x3d.service", service),
            ("x3d.service_start", "automatic"),
            ("x3d.driver", "1.0.0.12"),
            ("game_mode", "on"),
        ]
        .iter()
        .map(|(k, v)| Item::new(k, v).expect("item"))
        .collect()
    }

    /// A store whose last snapshot, taken at 18:04, has the V-Cache service stopped.
    fn view(dir: &TestDir) -> StoreView {
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let mut w = Writer::new(conn, StagePolicy::default());
        crate::analytics::tests::no_flush(&w);
        let snapshot =
            Snapshot::new(Timestamp::from_secs(STORED), x3d("stopped")).expect("snapshot");
        w.record_inventory(&snapshot).expect("inventory");
        w.stage().expect("stage");
        drop(w);
        StoreView::open(&dir.join("perfy.db")).expect("view")
    }

    fn evaluate(view: &StoreView, refresh: Option<&dyn Refresh>) -> crate::advice_cmd::Evaluation {
        crate::advice_cmd::evaluate_fresh(view, Timestamp::from_secs(NOW), refresh)
            .expect("evaluate")
    }

    fn d5(view: &StoreView, refresh: Option<&dyn Refresh>) -> perfy_analyze::advice::Item {
        let e = evaluate(view, refresh);
        e.day0.item(RuleId::D5, Check::DayZero).expect("D5").clone()
    }

    fn clock() -> Arc<dyn Clock> {
        Arc::new(ManualClock::new(Timestamp::from_secs(NOW)))
    }

    fn refresher(read: Read, wait: Duration) -> Arc<Refresher> {
        make(
            read,
            None,
            None,
            clock(),
            Limits { wait, ..LIMITS },
            crate::logging::null(),
            crate::settings_control::RecordingSwitch::default(),
        )
    }

    /// The service the user started after the hourly snapshot is running in the fresh reading: D5 is Ok and says
    /// when the inventory was read; the stored snapshot alone still gives the old advice.
    #[test]
    fn a_service_started_since_the_snapshot_clears_the_advice_and_the_item_says_when() {
        let dir = TestDir::new("advice-refresh-x3d");
        let view = view(&dir);
        let stale = d5(&view, None);
        assert_eq!(stale.state, State::Advised, "{}", stale.summary);
        let read: Read =
            Arc::new(|prev, at| prev.with_families_replaced(&["x3d"], &x3d("running"), at));
        let refresh = refresher(read, READ_WAIT);
        let fresh = d5(&view, Some(&*refresh));
        assert_eq!(fresh.state, State::Ok, "{}", fresh.summary);
        let taken = |item: &perfy_analyze::advice::Item| {
            item.evidence
                .iter()
                .find(|e| e.source.text() == "derived inventory taken")
                .map(|e| e.value.clone())
        };
        assert_eq!(taken(&fresh).as_deref(), Some("2026-10-15 18:30 UTC"));
        assert_eq!(taken(&stale).as_deref(), Some("2026-10-15 18:04 UTC"));
    }

    /// A reading that hangs or panics gives the stored snapshot, not an error or a stuck evaluation.
    #[test]
    fn a_reading_that_hangs_or_panics_leaves_the_stored_snapshot() {
        let dir = TestDir::new("advice-refresh-faults");
        let view = view(&dir);
        let hang: Read = Arc::new(|prev, _| {
            std::thread::sleep(Duration::from_secs(3));
            prev.clone()
        });
        let panic: Read = Arc::new(|_, _| panic!("a source panicked"));
        for read in [hang, panic] {
            let refresh = refresher(read, Duration::from_millis(200));
            let item = d5(&view, Some(&*refresh));
            assert_eq!(item.state, State::Advised, "{}", item.summary);
        }
    }

    /// A reading that blocks until `release` is set (at most 30 s), counting its calls.
    fn blocking(calls: &Arc<AtomicUsize>, release: &Arc<AtomicBool>) -> Read {
        let (calls, release) = (Arc::clone(calls), Arc::clone(release));
        Arc::new(move |prev, _| {
            calls.fetch_add(1, Ordering::SeqCst);
            let start = Instant::now();
            while !release.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(30) {
                std::thread::sleep(Duration::from_millis(5));
            }
            prev.clone()
        })
    }

    /// Waits up to 10 s for the reading of `refresh` to end.
    fn ended(refresh: &Refresher) -> bool {
        let start = Instant::now();
        while refresh.running() > 0 && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
        }
        refresh.running() == 0
    }

    /// N3L-F01: 50 evaluations while a reading hangs start no second reading (one thread in all), each uses the
    /// stored snapshot; once the hung reading ends, the next evaluation reads again. Item 601 (BC-87): the first
    /// evaluation gives up after 20 ms, before a loaded PC has run the reading's thread, so the test waits until that
    /// reading has begun; the last evaluation, which wants its reading, waits for it up to 60 s.
    #[test]
    fn a_hung_reading_called_50_times_leaves_one_thread_and_the_next_reads_once_it_ends() {
        let (calls, release) = (
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicBool::new(false)),
        );
        let mut refresh = refresher(blocking(&calls, &release), Duration::from_millis(20));
        let previous =
            Snapshot::new(Timestamp::from_secs(STORED), x3d("stopped")).expect("snapshot");
        let evaluate_stored = |n: usize| {
            (0..n)
                .filter(|_| matches!(refresh.refresh(&previous), Refreshed::Stored(_)))
                .count()
        };
        let first = evaluate_stored(1);
        let start = Instant::now();
        while calls.load(Ordering::SeqCst) == 0 && start.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let stored = first + evaluate_stored(49);
        assert_eq!(
            (stored, calls.load(Ordering::SeqCst), refresh.running()),
            (50, 1, 1)
        );
        release.store(true, Ordering::SeqCst);
        assert!(ended(&refresh), "the released reading did not end");
        Arc::get_mut(&mut refresh)
            .expect("the test alone holds the refresher")
            .limits
            .wait = Duration::from_secs(60);
        assert!(matches!(refresh.refresh(&previous), Refreshed::Fresh(_)));
        assert_eq!((calls.load(Ordering::SeqCst), refresh.running()), (2, 0));
    }

    /// N3L-F01: the Inputs paragraph says when the stored snapshot is used and why (a reading past its wait, a
    /// reading that still runs), and names the facts read again otherwise.
    #[test]
    fn the_inputs_paragraph_says_whether_the_facts_were_read_again() {
        let dir = TestDir::new("advice-refresh-inputs");
        let view = view(&dir);
        let (calls, release) = (
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicBool::new(false)),
        );
        let hung = refresher(blocking(&calls, &release), Duration::from_millis(20));
        let first = evaluate(&view, Some(&*hung)).inputs;
        let second = evaluate(&view, Some(&*hung)).inputs;
        release.store(true, Ordering::SeqCst);
        assert!(ended(&hung), "the released reading did not end");
        let fresh: Read =
            Arc::new(|prev, at| prev.with_families_replaced(&["x3d"], &x3d("running"), at));
        let read = evaluate(&view, Some(&*refresher(fresh, READ_WAIT))).inputs;
        let line = |inputs: &str| {
            inputs
                .lines()
                .find(|l| l.contains("inventory snapshot of"))
                .unwrap_or_default()
                .trim()
                .to_owned()
        };
        assert_eq!(
            line(&first),
            "inventory snapshot of 2026-10-15T18:04:00Z (6 items); the facts a user fixes were not read again \
             (the reading did not end within 0.02 s)"
        );
        assert_eq!(
            line(&second),
            "inventory snapshot of 2026-10-15T18:04:00Z (6 items); the facts a user fixes were not read again \
             (the reading started at 2026-10-15T18:30:00Z still runs)"
        );
        assert_eq!(
            line(&read),
            format!(
                "inventory snapshot of 2026-10-15T18:04:00Z (6 items); {} read again at 2026-10-15T18:30:00Z; {}",
                crate::advice_cmd::READ_AGAIN,
                crate::advice_cmd::NOT_READ_AGAIN
            )
        );
    }

    /// A writer thread on a new store in `dir`, without maintenance passes.
    fn writer_thread(dir: &TestDir) -> perfy_store::writer_thread::WriterHandle {
        let conn = open(&dir.join("perfy.db"), Access::ReadWrite).expect("open");
        let config = perfy_store::writer_thread::ThreadConfig {
            maintenance_every: None,
            ..perfy_store::writer_thread::ThreadConfig::new(clock())
        };
        let w = Writer::new(conn, StagePolicy::default());
        crate::analytics::tests::no_flush(&w);
        perfy_store::writer_thread::spawn(w, config).expect("writer thread")
    }

    /// `x3d(service)` with a memory speed.
    fn with_speed(service: &str, speed: &str) -> Vec<Item> {
        let mut items = x3d(service);
        items.push(Item::new("memory.0.configured_speed", speed).expect("item"));
        items
    }

    /// The keys of the inventory change events stored within `[from, to)`.
    fn change_keys(dir: &TestDir, from: i64, to: i64) -> Vec<String> {
        let conn = open(&dir.join("perfy.db"), Access::ReadOnly).expect("open");
        perfy_store::event::load_range(&conn, Timestamp::from_secs(from), Timestamp::from_secs(to))
            .expect("events")
            .into_iter()
            .filter_map(|e| match e {
                perfy_store::event::Event::InventoryChange { key, .. } => Some(key),
                _ => None,
            })
            .collect()
    }

    /// N3L-F05: the inventory thread stores a newer snapshot (a memory speed change) while an evaluation reads the
    /// machine again on the older one: the store keeps the newer memory speed with the fresh V-Cache service, and
    /// the only change event of the reading is the service's (no event reverting the memory speed).
    #[test]
    fn a_reading_on_an_older_snapshot_stores_only_the_facts_read_again() {
        let dir = TestDir::new("advice-refresh-base");
        let handle = writer_thread(&dir);
        let sender = handle.sender();
        let older = Snapshot::new(Timestamp::from_secs(STORED), with_speed("stopped", "4800"))
            .expect("snapshot");
        sender.inventory(older.clone()).expect("older");
        let newer = Snapshot::new(
            Timestamp::from_secs(NOW - 60),
            with_speed("stopped", "6000"),
        )
        .expect("snapshot");
        sender.inventory(newer).expect("newer");
        let read: Read =
            Arc::new(|prev, at| prev.with_families_replaced(&["x3d"], &x3d("running"), at));
        let refresh = make(
            read,
            None,
            Some(sender),
            clock(),
            LIMITS,
            crate::logging::null(),
            crate::settings_control::RecordingSwitch::default(),
        );
        let Refreshed::Fresh(fresh) = refresh.refresh(&older) else {
            panic!("not read again");
        };
        assert_eq!(
            fresh.get("memory.0.configured_speed"),
            Some("4800"),
            "evaluated on its base"
        );
        handle.flush().expect("flush");
        let view = StoreView::open(&dir.join("perfy.db")).expect("view");
        let stored = view.latest_inventory().expect("read").expect("a snapshot");
        assert_eq!(
            (
                stored.taken_at,
                stored.get("memory.0.configured_speed"),
                stored.get("x3d.service")
            ),
            (Timestamp::from_secs(NOW), Some("6000"), Some("running"))
        );
        assert_eq!(change_keys(&dir, NOW, NOW + 1), ["x3d.service"]);
        drop(refresh);
        handle.shutdown().expect("shutdown");
    }

    /// N3L-F04: with the writer's queue full (a stalled writer), the evaluation does not wait: it gets the fresh
    /// reading at once, and the reading is not queued.
    #[test]
    fn a_full_writer_queue_does_not_hold_the_evaluation() {
        let (sender, queue) = perfy_store::writer_thread::unread(1);
        let filler = Snapshot::new(Timestamp::from_secs(STORED), x3d("stopped")).expect("snapshot");
        sender
            .try_inventory_families(FamiliesReading {
                families: vec!["x3d"],
                reading: filler.clone(),
            })
            .expect("the queue's one place");
        let read: Read =
            Arc::new(|prev, at| prev.with_families_replaced(&["x3d"], &x3d("running"), at));
        let refresh = make(
            read,
            None,
            Some(sender),
            clock(),
            LIMITS,
            crate::logging::null(),
            crate::settings_control::RecordingSwitch::default(),
        );
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(refresh.refresh(&filler));
        });
        let answer = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the evaluation waited for the writer");
        let service = match &answer {
            Refreshed::Fresh(s) => s.get("x3d.service").map(str::to_owned),
            Refreshed::Stored(why) => Some(why.clone()),
        };
        assert_eq!((service.as_deref(), queue.drain()), (Some("running"), 1));
    }

    /// 200 evaluations `step` apart, each on the latest stored snapshot, whose readings alternate the power plan
    /// (a standard user's `powercfg /setactive` in a loop): the snapshots the refresh stored and the change events.
    fn flapping(step: Duration) -> (u64, usize) {
        let dir = TestDir::new("advice-refresh-flap");
        let handle = writer_thread(&dir);
        let sender = handle.sender();
        let first = Snapshot::new(Timestamp::from_secs(STORED), x3d("stopped")).expect("snapshot");
        sender.inventory(first).expect("first");
        handle.flush().expect("flush");
        let calls = Arc::new(AtomicUsize::new(0));
        let n = Arc::clone(&calls);
        let read: Read = Arc::new(move |prev, at| {
            let plan = if n.fetch_add(1, Ordering::SeqCst).is_multiple_of(2) {
                "High performance"
            } else {
                "Balanced"
            };
            let fresh = [Item::new("power.plan", plan).expect("item")];
            prev.with_families_replaced(&["power"], &fresh, at)
        });
        let manual = Arc::new(ManualClock::new(Timestamp::from_secs(NOW)));
        let clock: Arc<dyn Clock> = Arc::clone(&manual) as Arc<dyn Clock>;
        let refresh = make(
            read,
            None,
            Some(sender),
            clock,
            LIMITS,
            crate::logging::null(),
            crate::settings_control::RecordingSwitch::default(),
        );
        let conn = open(&dir.join("perfy.db"), Access::ReadOnly).expect("open");
        let step_us = i64::try_from(step.as_micros()).expect("step");
        for _ in 0..200 {
            let previous = perfy_store::inventory::latest(&conn)
                .expect("latest")
                .expect("a snapshot");
            assert!(matches!(refresh.refresh(&previous), Refreshed::Fresh(_)));
            handle.flush().expect("flush");
            manual.advance_micros(step_us);
        }
        let (rows, _) = perfy_store::inventory::summary(&conn).expect("summary");
        let end = NOW + 200 * i64::try_from(step.as_secs()).expect("secs") + 1;
        let events = change_keys(&dir, NOW, end).len();
        drop(refresh);
        handle.shutdown().expect("shutdown");
        (rows.saturating_sub(1), events)
    }

    /// N3L-F02: 200 readings that alternate the power plan within one interval store one snapshot with one change
    /// event, as the inventory thread stores the agent's alternating facts (SG3AR-F02).
    #[test]
    fn two_hundred_alternating_power_plans_within_the_interval_store_one_snapshot() {
        assert_eq!(flapping(Duration::from_secs(1)), (1, 1));
    }

    /// N3L-F02: over 100 minutes (200 readings 30 s apart) the refresh stores no more than the first reading and
    /// one per interval, the inventory thread's bound for facts that flap.
    #[test]
    fn alternating_power_plans_store_at_most_one_snapshot_per_interval() {
        let step = Duration::from_secs(30);
        let (stored, _) = flapping(step);
        let bound = 1 + 200 * step.as_secs() / LIMITS.store_every.as_secs();
        assert!(
            (2..=bound).contains(&stored),
            "{stored} stored, at most {bound}"
        );
    }

    /// S6-R2 (#88, DEC-184): while recording is stopped the refresh reads nothing and stores nothing; the evaluation
    /// uses the stored snapshot and says why.
    #[test]
    fn a_stopped_recording_reads_and_stores_nothing() {
        let reads = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counted = Arc::clone(&reads);
        let read: Read = Arc::new(move |prev, at| {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            prev.with_families_replaced(&["x3d"], &x3d("running"), at)
        });
        let (sender, queue) = perfy_store::writer_thread::unread(8);
        let recording = crate::settings_control::RecordingSwitch::until_known();
        let refresh = make(
            read,
            None,
            Some(sender),
            clock(),
            LIMITS,
            crate::logging::null(),
            recording,
        );
        let stored =
            Snapshot::new(Timestamp::from_secs(NOW - 3_600), Vec::new()).expect("snapshot");
        let answer = refresh.refresh(&stored);
        assert_eq!(
            (
                answer,
                reads.load(std::sync::atomic::Ordering::SeqCst),
                queue.drain()
            ),
            (Refreshed::Stored(RECORDING_STOPPED.to_owned()), 0, 0)
        );
    }
}
