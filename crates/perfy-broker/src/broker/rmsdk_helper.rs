//! The production Ryzen Master helper, `perfy-broker --helper rmsdk --sdk-dir <bin folder> [--reported <bits>
//! [--unlearned <bits>]]` (M4b,
//! security-architecture.md §4, threat model §9.5). The broker creates it as a child in a job, with the helper
//! mitigation set at creation, a System32-only `PATH`, the install folder as working folder and two anonymous
//! pipes ([`perfy_win::helper::spawn_piped`]); the broker also runs the driver pre-flight and the service
//! snapshots around the initialisation (it holds no vendor code, so a helper cannot hide a side effect from
//! it). The helper, in this order:
//!
//! 1. takes its channel (the two inherited pipe ends) and checks its arguments; nothing else is read from the
//!    environment;
//! 2. removes every privilege but SeChangeNotifyPrivilege (`SE_PRIVILEGE_REMOVED`);
//! 3. sets the COM security preset (SYSTEM only, packet privacy, `EOAC_DISABLE_AAA | EOAC_NO_CUSTOM_MARSHAL`)
//!    before any vendor DLL, so the SDK's own `CoInitializeSecurity` gets `RPC_E_TOO_LATE`;
//! 4. preloads the SDK's on-demand System32 modules by full path (`wkscli.dll`, BC-64; the batch-3 fix);
//! 5. loads `Device.dll`, then `Platform.dll`, through the verified loader with the pinned SHA-256, version
//!    and signer ([`super::pins::RMSDK`]; VC runtime from System32, imports from System32 only, module audit);
//! 6. initialises the SDK through the shim with the verified `GetPlatform` export, audits the modules again,
//!    and reports `Running` with its evidence (the module count of the audit and the privileges left in its
//!    token, SG3B-F05: the broker writes it into its `Running` event);
//! 7. opens the existing `Global\Access_PCI` (the broker creates it; a missing one stops the helper with
//!    `NotPresent`), then samples `GetCPUParameters` at most once per second ([`MIN_PERIOD`]; the SMU is shared
//!    with other tools), each call while that mutex is held ([`PciLock`], DEC-107 D3 B, SG5-F06: it serialises the
//!    SDK's SMN accesses with the PawnIO helper's and other tools'; a wait longer than [`LOCK_WAIT`] skips the
//!    sample and retries after [`CONTENDED_RETRY`]; while samples are skipped the helper sends an `Unavailable`
//!    status with reason `Contended` and the skipped count at the second skip in a row (a skip that the retry
//!    recovers sends nothing, item 495) and then once per [`MIN_PERIOD`], and `Running` at the next sample,
//!    CR-R11-F01/F02), and sends each sample as a fixed-layout record, judged by the
//!    record judgement that the store's repair applies too ([`judge`], `perfy_model::rmsdk::judge`, item 301): a
//!    record with a limit below 1 beside readings is a failed read (#152); a record of zeros, or one with a limit
//!    above its ceiling, a value outside its range, a single limit below 0 other than the PPT limit or a reading of 0
//!    in a field the CPU reports, is skipped too, with a `Transient` status per record (item 292, item 301, item
//!    305, item 304; a run of them that lasts [`UNFILLED_LIMIT`] of
//!    awake time ends the helper, follow-up review L-3); the fields the CPU reports are those that enough records of
//!    readings of this broker process gave a value other than 0, and not those it un-learned (`rmsdk::Learner`,
//!    follow-up review L2 and L3): the broker passes them to each start (`--reported <bits> --unlearned <bits>`,
//!    [`parse_args`]) and the helper learns from its own records; the samples and statuses are the broker's
//!    heartbeat; audits the modules
//!    every [`AUDIT_EVERY`] while it samples (SG3A-F06: the SDK can load modules after the audit of step 6), and a
//!    foreign module ends the helper with the reason;
//! 8. on `Resume` (sent by the broker after a system resume) un-initialises and initialises the SDK again,
//!    audits and reports `Running` again (the broker repeats its side-effect check); on `Stop`, or when the
//!    broker's end closes, it audits a last time, un-initialises and exits.
//!
//! Every failure is reported as an `Unavailable` status with a reason code before the helper exits. A
//! structured exception inside the SDK poisons the shim ([`crate::rmsdk`]): the helper exits and the broker
//! counts a crash. Without feature `rmsdk` the helper reports `BuiltWithoutFeature` and loads nothing.
//!
//! [`run`] holds the sequence after the vendor code is loaded, over the [`Sdk`], [`Channel`] and [`Clock`]
//! traits, so that the default test tier drives it with Rust doubles and the `rmsdk` tests drive it with the
//! real shim on the first-party fake SDK (`shim/rm_fake.cpp`); no test loads an AMD file.

use perfy_model::rmsdk::{self, Evidence, Learner, Refusal, Reported, Verdict};
use perfy_model::status::ReasonCode;
use perfy_wire::broker::{
    Body, COMMAND_LEN, Command, Record, RmField, RmSample, Source, State, Status,
};
use std::time::{Duration, Instant};

/// Exit codes of the helper process. The broker reads the status records, and the code decides whether the last
/// status explains the end: only after `OK` or `FAILED` does it (`supervisor::ends_itself`, item 292 review L2); any
/// other code, `USAGE` and `BUILT_WITHOUT_FEATURE` included, is a crash with that code.
pub mod exit {
    /// Stopped by the broker, or the broker went away.
    pub const OK: u8 = 0;
    /// Bad arguments or no channel: nothing could be reported.
    pub const USAGE: u8 = 2;
    /// Built without feature `rmsdk`.
    pub const BUILT_WITHOUT_FEATURE: u8 = 3;
    /// The SDK could not be loaded, initialised or read; the status record says why.
    pub const FAILED: u8 = 6;
}

/// The shortest time between two `GetCPUParameters` calls (sensors.md §3.4: at most 1 Hz).
pub const MIN_PERIOD: Duration = Duration::from_secs(1);
/// How often the helper looks for a command while it waits for the next sample.
pub const COMMAND_POLL: Duration = Duration::from_millis(100);
/// Consecutive failed reads after which the helper gives up (the broker restarts it with backoff).
pub const MAX_READ_FAILURES: u32 = 5;
/// The longest run of records the helper skips (item 292 follow-up review L-3): records of zeros, and records with a
/// limit above its ceiling or a value outside its range (item 301), one run whatever their kinds, from the first
/// record of the run to the current one, without a sample between them, in awake time: a step of the loop longer than
/// [`STEP_MAX`] spans a sleep of the PC and does not count. Longer than the longest run seen, 1 239 s of
/// records of zeros on 2026-11-10, which ended without a restart. At this bound the helper sends a status that says
/// so ([`unfilled_end`], [`out_of_range_end`]) and ends with `FAILED`, and the supervisor's restart initialises the
/// SDK again: a state that only a new `Init` clears, or one that lasts, costs at most one `Init` per bound (TM-57).
pub const UNFILLED_LIMIT: Duration = Duration::from_secs(1800);
/// The longest step of the sampling loop (from one look at the clock to the next) that counts toward a run of skipped
/// records ([`UNFILLED_LIMIT`]). An awake step lasts at most a command poll or a read ([`LOCK_WAIT`] and the SDK call),
/// and the broker ends a helper silent for its heartbeat (3 s); a longer step spans a sleep of the PC, which
/// `Instant` counts (QPC; BC-2680, item 292 security review F1: a run in progress at a sleep would otherwise end the
/// helper at the first record read after the wake, before the broker's resume and its settle phase).
pub const STEP_MAX: Duration = Duration::from_secs(10);
/// Module audit while sampling (SG3A-F06, threat model §9.4 step 7).
pub const AUDIT_EVERY: Duration = Duration::from_secs(600);
/// Longest wait for `Global\Access_PCI` before a sample is skipped (the PawnIO helper's wait).
pub const LOCK_WAIT: Duration = super::pawnio_helper::LOCK_WAIT;
/// The next attempt after a skipped sample: no SDK call was made, so the 1 Hz limit still holds, and a short
/// contention does not leave the broker's heartbeat (3 s) without a sample.
pub const CONTENDED_RETRY: Duration = Duration::from_millis(250);

/// Why the SDK could not be used: the reason code and a refining number for the status record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub reason: ReasonCode,
    pub code: u32,
    pub detail: String,
}

impl Failure {
    pub fn new(reason: ReasonCode, code: u32, detail: impl Into<String>) -> Failure {
        Failure {
            reason,
            code,
            detail: detail.into(),
        }
    }
}

/// A failed `GetCPUParameters` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadError {
    /// The SDK state is unknown (a structured exception): the helper must exit.
    pub fatal: bool,
    pub code: u32,
    pub detail: String,
}

/// The loaded SDK as the sampling loop sees it.
pub trait Sdk {
    /// Initialises the SDK (again, after `shutdown`).
    fn init(&mut self) -> Result<(), Failure>;
    /// One `GetCPUParameters` sample.
    fn read(&mut self) -> Result<RmSample, ReadError>;
    /// Un-initialises the SDK (no-op when not initialised).
    fn shutdown(&mut self);
    /// The module audit (step 7 of the loader): only System32, WinSxS, the install folder and the verified
    /// vendor files.
    fn audit(&mut self) -> Result<(), Failure>;
    /// The detail of the `Running` status: what the broker's review evidence needs (at most
    /// `perfy_wire::broker::DETAIL_LEN` characters are sent).
    fn evidence(&mut self) -> String {
        String::new()
    }
}

/// The helper's ends of its pipes.
pub trait Channel {
    /// Sends one record; an error means the broker is gone.
    fn send(&mut self, record: &[u8]) -> Result<(), String>;
    /// A whole command if one is waiting; `Err` once the broker's end is closed.
    fn poll(&mut self) -> Result<Option<[u8; COMMAND_LEN]>, String>;
}

/// `Global\Access_PCI` around each `GetCPUParameters` (DEC-107 D3 B, SG5-F06).
pub trait PciLock {
    /// Runs `f` while the mutex is held (an abandoned mutex counts as held: the SDK selects its own registers);
    /// `Err` with the reason when it could not be taken within [`LOCK_WAIT`] (the sampling loop reports it).
    fn with_pci<R>(&mut self, f: impl FnOnce() -> R) -> Result<R, String>;
}

/// The bus mutex of a real helper: the existing object, opened for wait and release only.
pub struct PciMutex {
    mutex: perfy_win::busmutex::BusMutex,
}

impl PciMutex {
    /// Opens the production `Global\Access_PCI` (the broker created it if it was missing).
    pub fn production() -> Result<PciMutex, String> {
        PciMutex::open(super::pawnio_calls::Bus::Pci.mutex_name())
    }

    /// A test name (`Local\perfy-test-...`), created by the test: only in test builds, never with a real SDK.
    #[cfg(test)]
    pub fn injected(name: &str) -> PciMutex {
        PciMutex::open(name).unwrap_or_else(|e| panic!("{e}"))
    }

    fn open(name: &str) -> Result<PciMutex, String> {
        match perfy_win::busmutex::BusMutex::open(name) {
            Ok(Some(mutex)) => Ok(PciMutex { mutex }),
            Ok(None) => Err(format!("{name} does not exist")),
            Err(e) => Err(format!("{name}: {e}")),
        }
    }
}

/// The detail of the `Contended` status, count first (the wire keeps [`perfy_wire::broker::DETAIL_LEN`]
/// characters). CR-R11-F02: the helper runs detached without standard handles, so the skipped count travels on the
/// wire, and the broker writes it into its state event.
pub fn contended_detail(why: &str, skipped: u64) -> String {
    format!("{skipped} skipped, {why}")
}

impl PciLock for PciMutex {
    fn with_pci<R>(&mut self, f: impl FnOnce() -> R) -> Result<R, String> {
        let name = self.mutex.name();
        let why = match self.mutex.wait(LOCK_WAIT) {
            Ok(
                perfy_win::busmutex::Wait::Acquired(held)
                | perfy_win::busmutex::Wait::Abandoned(held),
            ) => {
                let r = f();
                drop(held);
                return Ok(r);
            }
            Ok(perfy_win::busmutex::Wait::TimedOut) => format!("{name} held for the whole wait"),
            Err(e) => format!("{name} wait failed: {e}"),
        };
        Err(why)
    }
}

/// Time as the loop needs it.
pub trait Clock {
    fn now(&self) -> Instant;
    fn sleep(&self, d: Duration);
    /// `QueryPerformanceCounter`.
    fn qpc(&self) -> u64;
}

/// The system clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
    fn sleep(&self, d: Duration) {
        std::thread::sleep(d);
    }
    fn qpc(&self) -> u64 {
        perfy_win::clock::qpc_now()
    }
}

/// Numbers and sends the records of one helper.
struct Out<'a, C: Channel, K: Clock> {
    channel: &'a mut C,
    clock: &'a K,
    seq: u64,
}

impl<C: Channel, K: Clock> Out<'_, C, K> {
    fn record(&mut self, body: Body) -> Result<(), String> {
        let record = Record {
            source: Source::Rmsdk,
            seq: self.seq,
            qpc: self.clock.qpc(),
            body,
        };
        self.seq = self.seq.wrapping_add(1);
        let bytes = record.encode().map_err(|e| e.to_string())?;
        self.channel.send(&bytes)
    }

    fn status(
        &mut self,
        state: State,
        reason: Option<ReasonCode>,
        code: u32,
        detail: &str,
    ) -> Result<(), String> {
        self.record(Body::Status(Status::new(state, reason, code, detail)))
    }

    fn failure(&mut self, f: &Failure) -> Result<(), String> {
        self.status(State::Unavailable, Some(f.reason), f.code, &f.detail)
    }
}

/// Initialises the SDK and audits the modules; reports `Running`, or the failure.
fn start<S: Sdk, C: Channel, K: Clock>(
    sdk: &mut S,
    out: &mut Out<'_, C, K>,
) -> Result<bool, String> {
    out.status(State::Starting, None, 0, "initialising the SDK")?;
    if let Err(f) = sdk.init().and_then(|()| sdk.audit()) {
        out.failure(&f)?;
        return Ok(false);
    }
    let evidence = sdk.evidence();
    out.status(State::Running, None, 0, &evidence)?;
    Ok(true)
}

/// The loop after the SDK is loaded (steps 6 to 8 of the module documentation), for a CPU that the broker's earlier
/// helpers found to report `reported` and whose fields `unlearned` it un-learned (item 304). Returns the exit code.
pub fn run<S: Sdk, C: Channel, K: Clock, L: PciLock>(
    sdk: &mut S,
    channel: &mut C,
    clock: &K,
    lock: &mut L,
    reported: Reported,
    unlearned: Reported,
) -> u8 {
    let mut out = Out {
        channel,
        clock,
        seq: 0,
    };
    let learner = Learner::new(Evidence::PRODUCTION, reported, unlearned);
    let code = match sample_loop(sdk, &mut out, lock, learner) {
        Ok(code) => code,
        // The broker is gone: nothing to report to.
        Err(_) => exit::OK,
    };
    // The audit after the last call (SG1A-F04): its result can only be reported while the broker listens.
    if let Err(f) = sdk.audit() {
        let _ = out.failure(&f);
    }
    sdk.shutdown();
    code
}

fn sample_loop<S: Sdk, C: Channel, K: Clock, L: PciLock>(
    sdk: &mut S,
    out: &mut Out<'_, C, K>,
    lock: &mut L,
    mut learner: Learner,
) -> Result<u8, String> {
    if !start(sdk, out)? {
        return Ok(exit::FAILED);
    }
    // Item 304: the learner's clock (follow-up review L2 and L3).
    let origin = out.clock.now();
    let mut next_read = out.clock.now();
    let mut next_audit = out.clock.now() + AUDIT_EVERY;
    let mut failures = 0u32;
    // CR-R11-F01: samples skipped on a held PCI mutex, in total and in the current run of skips (attempts in a row
    // that found the mutex held, item 495); whether a `Contended` status went out since the last sample, and the
    // next one of that run.
    let mut skipped = 0u64;
    let mut run_skips = 0u32;
    let mut contended = false;
    let mut next_contended_status = out.clock.now();
    // Item 292 (review L1) and item 301: when the current run of skipped records (records of zeros, records with a
    // value outside its range, one run whatever their kinds) began, at the first one skipped since the last sample or
    // initialisation (failed reads and samples skipped on a held PCI mutex do not end the run); bounded by
    // UNFILLED_LIMIT (follow-up review L-3) in awake time: moved forward past each step that spans a sleep.
    let mut unfilled_since: Option<Instant> = None;
    // The previous look at the clock (STEP_MAX).
    let mut last_look = out.clock.now();
    loop {
        if let Some(bytes) = out.channel.poll()? {
            match Command::decode(&bytes) {
                Ok(Command::Stop) => return Ok(exit::OK),
                Ok(Command::Resume) => {
                    sdk.shutdown();
                    if !start(sdk, out)? {
                        return Ok(exit::FAILED);
                    }
                    failures = 0;
                    unfilled_since = None;
                    // The SDK was just initialised: the next read waits a full period.
                    next_read = out.clock.now() + MIN_PERIOD;
                    next_audit = out.clock.now() + AUDIT_EVERY;
                }
                Err(e) => {
                    out.status(
                        State::Unavailable,
                        Some(ReasonCode::Transient),
                        0,
                        &format!("malformed command: {e}"),
                    )?;
                    return Ok(exit::FAILED);
                }
            }
        }
        let now = out.clock.now();
        // Item 292 security review F1 (BC-2680): a step longer than STEP_MAX spans a sleep of the PC, which `Instant`
        // counts; the run of skipped records does not count it, so a run in progress at a sleep is not ended by the
        // first record read after the wake.
        let step = now.saturating_duration_since(last_look);
        last_look = now;
        if step > STEP_MAX
            && let Some(since) = unfilled_since.as_mut()
        {
            *since = since.checked_add(step).map_or(now, |moved| moved.min(now));
        }
        if now < next_read {
            out.clock.sleep((next_read - now).min(COMMAND_POLL));
            continue;
        }
        if now >= next_audit {
            next_audit = now + AUDIT_EVERY;
            if let Err(f) = sdk.audit() {
                out.failure(&f)?;
                return Ok(exit::FAILED);
            }
        }
        // At most one call per MIN_PERIOD: the next one is due a full period after this one started.
        next_read = now + MIN_PERIOD;
        let attempt = lock.with_pci(|| sdk.read());
        if attempt.is_ok() {
            // The mutex was taken: a run of skips ends, whatever the read gave.
            run_skips = 0;
        }
        let read = match attempt {
            Ok(Ok(record)) => {
                match judged(record, &mut learner, now.saturating_duration_since(origin)) {
                    Ok(sample) => Ok(sample),
                    // Item 304 follow-up review L3: the record that un-learned its field is skipped as the others of its
                    // kind, then one Running status says that the field's zeros are dropped again, its code naming the
                    // field, so that the supervisor un-learns it for the broker process too.
                    Err((refusal, Some(field))) => {
                        unfilled_since.get_or_insert(now);
                        out.status(
                            State::Unavailable,
                            Some(ReasonCode::Transient),
                            0,
                            &refusal_detail(&refusal),
                        )?;
                        out.status(
                            State::Running,
                            None,
                            refusal_code(&refusal),
                            &unlearned_detail(field),
                        )?;
                        continue;
                    }
                    // #152 (BC-2909): a record the SDK returns as a success with limits no CPU has beside readings, or
                    // with no reading present, is a failed read, never a sample (beside readings of 0 it is skipped
                    // below, follow-up review I-2).
                    Err((refusal @ Refusal::LowLimit(..), _)) => Err(ReadError {
                        fatal: false,
                        code: 0,
                        detail: refusal_detail(&refusal),
                    }),
                    // Item 292 (review L1): a record of zeros is skipped as a sample on a held PCI mutex is: no sample,
                    // and neither a failed read nor a read that ends a run of them. The SDK fills its record again on
                    // its own (runs of up to 21 minutes, 2026-11-08 to 2026-11-10); ending the helper would run the
                    // SDK's `Init` again, outside the PCI mutex (TM-57), at every restart. Item 301: so is a record with
                    // a limit above its ceiling or a value outside its range; item 305: one with a single limit below 0
                    // other than the PPT limit; item 304: one with a reading of 0 in a field the CPU reports (the end of a
                    // run of either is that of a value out of range, its code naming the field).
                    // One status per skipped record, naming its
                    // kind and at most one a second (the reads' period), keeps the broker's heartbeat. Follow-up review
                    // L-3: a run of skipped records, whatever their kinds, that lasts UNFILLED_LIMIT ends the helper, so
                    // that the supervisor's restart initialises the SDK again: a false refusal on hardware nobody here
                    // owns costs readings and, while it lasts, one restart and `Init` per UNFILLED_LIMIT, until two runs
                    // in a row end on records refused for the same field, which the supervisor then holds
                    // `NotSupported` (integration security review M1 and L1). The record that ends the run is reported
                    // as every skipped record is, then the end, whose code names that record's field (`refusal_code`).
                    Err((refusal, None)) => {
                        let since = *unfilled_since.get_or_insert(now);
                        if now.saturating_duration_since(since) >= UNFILLED_LIMIT {
                            let end = match refusal {
                                Refusal::Unfilled => unfilled_end(),
                                _ => out_of_range_end(),
                            };
                            out.status(
                                State::Unavailable,
                                Some(ReasonCode::Transient),
                                0,
                                &refusal_detail(&refusal),
                            )?;
                            out.status(
                                State::Unavailable,
                                Some(ReasonCode::Transient),
                                refusal_code(&refusal),
                                &end,
                            )?;
                            return Ok(exit::FAILED);
                        }
                        out.status(
                            State::Unavailable,
                            Some(ReasonCode::Transient),
                            0,
                            &refusal_detail(&refusal),
                        )?;
                        continue;
                    }
                }
            }
            Ok(Err(e)) => Err(e),
            Err(why) => {
                // Another tool held the PCI mutex: no SDK call was made; the sample is skipped and tried again after
                // CONTENDED_RETRY. Item 495 (BC-351): a skip that the retry recovers is a sample a quarter of a
                // second late, not a change of state, so the first skip of a run sends nothing; from the second in a
                // row (the retry found the mutex held too, the PawnIO helper's rule, BC-350) a `Contended` status
                // goes out, then once per period while the run lasts. It keeps the broker's heartbeat (3 s)
                // satisfied while a long hold lasts, so the hold is shown as `Contended` instead of a hung helper
                // and a crash loop (CR-R11-F01); its count covers every skip.
                skipped = skipped.saturating_add(1);
                run_skips = run_skips.saturating_add(1);
                if run_skips >= 2 && (!contended || now >= next_contended_status) {
                    out.status(
                        State::Unavailable,
                        Some(ReasonCode::Contended),
                        0,
                        &contended_detail(&why, skipped),
                    )?;
                    next_contended_status = now + MIN_PERIOD;
                    contended = true;
                }
                next_read = now + CONTENDED_RETRY;
                continue;
            }
        };
        match read {
            Ok(sample) => {
                if failures > 0 || contended || unfilled_since.is_some() {
                    out.status(State::Running, None, 0, "")?;
                }
                failures = 0;
                contended = false;
                unfilled_since = None;
                out.record(Body::Sample(sample))?;
            }
            Err(e) if e.fatal => {
                out.status(
                    State::Unavailable,
                    Some(ReasonCode::Transient),
                    e.code,
                    &e.detail,
                )?;
                return Ok(exit::FAILED);
            }
            Err(e) => {
                failures = failures.saturating_add(1);
                out.status(
                    State::Unavailable,
                    Some(ReasonCode::Transient),
                    e.code,
                    &e.detail,
                )?;
                if failures >= MAX_READ_FAILURES {
                    return Ok(exit::FAILED);
                }
            }
        }
    }
}

/// What a status detail of a judged record puts before the refusal's detail: the SDK call that returned the record.
pub const CALL: &str = "GetCPUParameters: ";

/// The start of the status detail of every refusal ([`CALL`] and `perfy_model::rmsdk::NOT_READINGS`). After a verified
/// start, the staged install and re-enable steps record instead of failing a newest state event that starts with
/// "rmsdk: Unavailable (Transient): " and this prefix: a read failure caused outside the installation, a limit below 1
/// beside readings (`Test-PerfyEvidenceOutside` in `scripts/admin/PerfyAdmin.psm1`, HELPER-OUTSIDE, BC-2911; item 292
/// review I1), or a record the helper skips, which proves no reading ([`ZEROS`], [`OUT_OF_RANGE`];
/// `Test-PerfyEvidenceUnfilled`).
pub const NOT_READINGS: &str = "GetCPUParameters: not readings (";

/// The status detail of a skipped record of zeros (`Refusal::Unfilled`).
pub const UNFILLED: &str = "GetCPUParameters: not readings (every reading 0)";

/// The start of the details of the records of zeros: [`UNFILLED`] and [`unfilled_end`]. After a verified start, the
/// staged steps wait for a newest state that starts with "rmsdk: Unavailable (Transient): " and this text (at most
/// 5 s more, as for `Contended`), then record it with the note that no reading is proven, since the cause of the
/// records of zeros is not established (`Test-PerfyEvidenceUnfilled`, item 292 follow-up review L-2).
pub const ZEROS: &str = "GetCPUParameters: not readings (every reading 0";

/// The start of the status detail of the end of a run of skipped records whose last one held a limit above its ceiling
/// or a value outside its range ([`out_of_range_end`], item 301). The staged steps treat it, and the status of each
/// such record (the field, its value and its unit, `...(SoC voltage 2.3 V)`, and `too high` after a limit above its
/// ceiling), as the records of zeros (`Test-PerfyEvidenceUnfilled`).
pub const OUT_OF_RANGE: &str = "GetCPUParameters: not readings (values out of range";

/// The status detail of a run of skipped records that reached [`UNFILLED_LIMIT`] on a record of zeros, before the
/// helper ends (item 292 follow-up review L-3): "GetCPUParameters: not readings (every reading 0 for 1800 s)".
pub fn unfilled_end() -> String {
    format!("{ZEROS} for {} s)", UNFILLED_LIMIT.as_secs())
}

/// The status detail of a run of skipped records that reached [`UNFILLED_LIMIT`] on a record with a limit above its
/// ceiling, a value outside its range or a reading of 0 in a field the CPU reports (item 304: a value outside what that
/// field holds on this CPU), before the helper ends (item 301): "GetCPUParameters: not readings (values out of range
/// for 1800 s)".
pub fn out_of_range_end() -> String {
    format!("{OUT_OF_RANGE} for {} s)", UNFILLED_LIMIT.as_secs())
}

/// The code of the status that ends a run of skipped records ([`unfilled_end`], [`out_of_range_end`]): for a record
/// refused for a field (a limit above its ceiling, a value outside its range), 1 plus the field's position in the
/// record, so that the supervisor tells two runs that ended on the same field (integration security review M1); 0 for
/// a record of zeros.
pub fn refusal_code(refusal: &Refusal) -> u32 {
    refusal
        .field()
        .and_then(|field| u32::try_from(field.index()).ok())
        .map_or(0, |at| at.saturating_add(1))
}

/// The field that the code of a run's end names ([`refusal_code`]); `None` for 0 and for a code no field has.
pub fn refused_field(code: u32) -> Option<rmsdk::Field> {
    let at = usize::try_from(code.checked_sub(1)?).ok()?;
    rmsdk::FIELDS.get(at).copied()
}

/// The status detail of a refused record: [`CALL`] and the refusal's detail (`not readings (...)`, at most
/// `perfy_model::rmsdk::MAX_DETAIL` printable ASCII characters, so that the whole holds in the wire's 64): [`UNFILLED`]
/// for a record of zeros, and [`NOT_READINGS`] followed by the field, its value and its unit for the others.
pub fn refusal_detail(refusal: &Refusal) -> String {
    if *refusal == Refusal::Unfilled {
        return UNFILLED.to_owned();
    }
    let detail = refusal.detail();
    match detail.strip_prefix(rmsdk::NOT_READINGS) {
        Some(rest) => format!("{NOT_READINGS}{rest}"),
        None => format!("{CALL}{detail}"),
    }
}

/// Judges a record with the judgement that the store's one-time repair applies to the stored records
/// (`perfy_model::rmsdk::judge`, sensors.md §3.4, DEC-217; one rule for both, so they agree on every record, and
/// `rmsdk::VERSION` names it): `Ok` with the record of readings, the fields the judgement drops left out, or the
/// refusal. Each check takes the value the store keeps, a stored field rounded to the resolution of its series
/// (`Field::as_stored`, integration security review I1: a Tctl of 0.05 °C is stored as 0 °C), and a refusal names the
/// value as read. In short (the judgement's documentation has the reasons):
///
/// 0. a value outside its range in one of the six fields the collector does not store (the average core voltage, the
///    peak core clock, the VDD and SoC powers, the fabric clock and the highest core clock) is dropped, as if absent
///    (integration security review M1: their ranges rest on 40 samples of one PC, and a refusal for one of them would
///    cost every reading of a CPU that leaves its range);
/// 1. a record whose every reading present is 0, at least one present, is not readings, whatever its limits, low or
///    high, and its clock settings (item 292, D4, BC-08: the shim zeroes the SDK's `CPUParameters` before each call,
///    so a field the SDK did not fill reads exactly 0, and no reading of a running CPU is exactly 0): judged first, so
///    that every record of zeros is skipped alike, the record of #152 among them (item 292 follow-up review I-2);
/// 2. a PPT limit below 1 W, or two or more limits below 1 (W, A, °C), refuse the record (#152, a failed read); a
///    single other limit from 0 to below 1 is dropped (review M1: a CPU may report a limit it does not have as 0
///    rather than -1), and one below 0 refuses the record after the checks of step 3 (item 305, DEC-221: no limit
///    setting is negative), skipped as a value out of range is;
/// 3. a limit above the ceiling of its unit (10 000 W, 10 000 A, 200 °C: ten times the highest setting found, since
///    a limit is a setting and "unlimited" reads high; DEC-217), or a reading or clock setting outside the store's
///    range of its quantity (DEC-125, DEC-181), refuses the record, since one impossible value shows that the SDK did
///    not fill it (item 301; item 292 review L3 dropped such a limit and kept the rest); a reading or clock setting
///    of exactly 0 is dropped;
/// 4. a stored reading of exactly 0 in a field the CPU reports (`reported`: the records of readings of this broker
///    process gave it a value other than 0) refuses the record (item 304, DEC-220): no reading of a running CPU that
///    reports the field is 0, so the 0 shows that the SDK did not fill the record.
///
/// The shim's record holds no value that is not finite, and no -1 (`RmSample::from_raw`).
pub fn judge(sample: RmSample, reported: Reported) -> Result<RmSample, Refusal> {
    let values: rmsdk::Values = sample.values.map(|v| v.map(f64::from));
    let verdict = rmsdk::judge(&values, reported);
    kept(sample, verdict)
}

/// [`judge`] with the fields `learner` reports, the record read at `at` (the learner's clock), and the learner told the
/// verdict (item 304 follow-up review L2 and L3): `Err` with the refusal and the field the learner un-learned on it, if
/// any.
fn judged(
    sample: RmSample,
    learner: &mut Learner,
    at: Duration,
) -> Result<RmSample, (Refusal, Option<rmsdk::Field>)> {
    // The judgement of `judge`, before the learner learns from it: a field un-learned on this record is still refused
    // in it.
    let reported = learner.reported();
    let values: rmsdk::Values = sample.values.map(|v| v.map(f64::from));
    let unlearned = learner.observe(&values, &rmsdk::judge(&values, reported), at);
    judge(sample, reported).map_err(|refusal| (refusal, unlearned))
}

/// The status detail that says the helper un-learned `field` (item 304 follow-up review L3), sent with state `Running`
/// and the field's code ([`refusal_code`]): "Tctl of 0 dropped again: 10 runs of 0 in 1 h". The supervisor knows it by
/// both and un-learns the field for the broker process; at most 57 printable ASCII characters.
pub fn unlearned_detail(field: rmsdk::Field) -> String {
    format!(
        "{} of 0 dropped again: {} runs of 0 in {} h",
        field.name(),
        rmsdk::UNLEARN_RUNS,
        rmsdk::UNLEARN_WINDOW.as_secs() / 3600
    )
}

/// The sample of a record judged `verdict`: the record without its dropped fields, or the refusal.
fn kept(mut sample: RmSample, verdict: Verdict) -> Result<RmSample, Refusal> {
    match verdict {
        Verdict::Keep(dropped) => {
            for field in dropped.fields() {
                if let Some(slot) = sample.values.get_mut(field.index()) {
                    *slot = None;
                }
            }
            Ok(sample)
        }
        Verdict::Refuse(refusal) => Err(refusal),
    }
}

/// The raw SDK values of a shim record, in [`RmField::ALL`] order.
pub fn raw_values(r: &crate::rmsdk::CpuRecord) -> [f64; RmField::COUNT] {
    [
        r.temperature,
        f64::from(r.ppt_value),
        f64::from(r.ppt_limit),
        f64::from(r.tdc_value_vdd),
        f64::from(r.tdc_limit_vdd),
        f64::from(r.edc_value_vdd),
        f64::from(r.edc_limit_vdd),
        f64::from(r.chtc_limit),
        r.peak_core_voltage,
        r.avg_core_voltage,
        r.soc_voltage,
        r.peak_speed,
        f64::from(r.vddcr_vdd_power),
        f64::from(r.vddcr_soc_power),
        f64::from(r.fclk_p0_freq),
        f64::from(r.cclk_fmax),
    ]
}

/// The SDK behind the first-party shim, given the address of a `GetPlatform` function.
pub struct ShimSdk {
    get_platform: std::ptr::NonNull<std::ffi::c_void>,
    shim: Option<crate::rmsdk::Shim>,
}

impl ShimSdk {
    /// # Safety
    ///
    /// `get_platform` must be the address of a function `IPlatform& GetPlatform(void)` (Platform.dll's
    /// verified export, or the tests' fake) in a module that stays loaded while this value lives.
    pub unsafe fn new(get_platform: std::ptr::NonNull<std::ffi::c_void>) -> ShimSdk {
        ShimSdk {
            get_platform,
            shim: None,
        }
    }

    fn shim_failure(e: crate::rmsdk::ShimError) -> Failure {
        use crate::rmsdk::ShimError;
        let (reason, code) = match e {
            ShimError::BuiltWithoutFeature => (ReasonCode::BuiltWithoutFeature, 0),
            ShimError::Seh(code) => (ReasonCode::Transient, code),
            _ => (ReasonCode::NotSupported, 0),
        };
        Failure::new(reason, code, format!("SDK initialisation: {e:?}"))
    }
}

impl Sdk for ShimSdk {
    fn init(&mut self) -> Result<(), Failure> {
        self.shim = None;
        // SAFETY: the caller of `new` guaranteed that `get_platform` is a GetPlatform-compatible function in
        // a module that stays loaded while `self` lives (and so while the shim lives).
        let shim =
            unsafe { crate::rmsdk::Shim::init(self.get_platform) }.map_err(Self::shim_failure)?;
        self.shim = Some(shim);
        Ok(())
    }

    fn read(&mut self) -> Result<RmSample, ReadError> {
        let Some(shim) = self.shim.as_mut() else {
            return Err(ReadError {
                fatal: true,
                code: 0,
                detail: "the SDK is not initialised".to_owned(),
            });
        };
        match shim.read_cpu() {
            Ok(r) => Ok(RmSample::from_raw(r.cores_reported, &raw_values(&r))),
            Err(e) => Err(read_error(e)),
        }
    }

    fn shutdown(&mut self) {
        self.shim = None;
    }

    fn audit(&mut self) -> Result<(), Failure> {
        Ok(())
    }
}

/// The failed read of a shim error: fatal when the SDK's state is unknown (a structured exception), with the code
/// and a detail that names the error. The detail of an SDK status, "GetCPUParameters: Sdk(<status>)", is one the
/// staged steps allow after a verified start (`Test-PerfyEvidenceOutside`, HELPER-OUTSIDE, BC-2911); that of a
/// structured exception is not.
fn read_error(e: crate::rmsdk::ShimError) -> ReadError {
    use crate::rmsdk::ShimError;
    ReadError {
        fatal: e.is_fatal(),
        code: match e {
            ShimError::Seh(c) => c,
            ShimError::Sdk(s) => s as u32,
            _ => 0,
        },
        detail: format!("GetCPUParameters: {e:?}"),
    }
}

/// The reason code of a loader refusal (sensors.md §16).
pub fn refusal_reason(r: &perfy_win::vendor::Refusal) -> ReasonCode {
    use perfy_win::vendor::RefusalClass;
    match r.class() {
        RefusalClass::UnsafeDirectoryAcl => ReasonCode::UnsafeDirectoryAcl,
        RefusalClass::HashNotAllowListed => ReasonCode::HashNotAllowListed,
        RefusalClass::VersionNotAllowListed => ReasonCode::VersionNotAllowListed,
        RefusalClass::SignatureInvalid => ReasonCode::SignatureInvalid,
        RefusalClass::RuntimeMissing => ReasonCode::VendorRuntimeMissing,
        RefusalClass::Os => ReasonCode::NotPresent,
    }
}

/// The production SDK: the verified modules, the shim and the module audit.
struct LoadedSdk {
    inner: ShimSdk,
    install_dir: String,
    verified: [String; 2],
    /// The module count of the last passed audit.
    modules_seen: usize,
    // Dropped last: the shim (in `inner`) un-initialises before the modules are freed.
    _modules: Vec<perfy_win::vendor::VendorModule>,
}

impl Sdk for LoadedSdk {
    fn init(&mut self) -> Result<(), Failure> {
        self.inner.init()
    }
    fn read(&mut self) -> Result<RmSample, ReadError> {
        self.inner.read()
    }
    fn shutdown(&mut self) {
        self.inner.shutdown();
    }
    fn audit(&mut self) -> Result<(), Failure> {
        let verified = [self.verified[0].as_str(), self.verified[1].as_str()];
        let modules = perfy_win::vendor::audit_modules(&self.install_dir, &verified)
            .map_err(|e| Failure::new(refusal_reason(&e), 0, format!("module audit: {e}")))?;
        self.modules_seen = modules.len();
        Ok(())
    }
    fn evidence(&mut self) -> String {
        evidence(
            self.modules_seen,
            perfy_win::process::token_dump().ok().as_ref(),
        )
    }
}

/// `modules=<n>; privileges=<names, comma-separated>` (`SE_PRIVILEGE_REMOVED` ones left out), or
/// `privileges=unreadable` when the token cannot be read.
pub fn evidence(modules: usize, token: Option<&perfy_win::process::TokenDump>) -> String {
    let privileges = token.map_or_else(
        || "unreadable".to_owned(),
        |t| {
            t.privileges
                .iter()
                .filter(|(_, attributes)| attributes & 0x4 == 0)
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>()
                .join(",")
        },
    );
    format!("modules={modules}; privileges={privileges}")
}

/// `GetPlatform` under its plain and its decorated export names.
const GET_PLATFORM: [&std::ffi::CStr; 2] = [c"GetPlatform", c"?GetPlatform@@YAAEAVIPlatform@@XZ"];

/// Steps 2 to 5 of the module documentation: privileges, COM preset, preload, verified load.
fn load(sdk_dir: &str, install_dir: &str) -> Result<LoadedSdk, Failure> {
    perfy_win::privilege::remove_all_except(&[perfy_win::privilege::KEPT])
        .map_err(|e| Failure::new(ReasonCode::NotSupported, 0, format!("privileges: {e}")))?;
    perfy_win::comsec::preset()
        .map_err(|e| Failure::new(ReasonCode::NotSupported, 0, format!("COM security: {e}")))?;
    perfy_win::oscheck::preload_sdk_on_demand_modules()
        .map_err(|e| Failure::new(ReasonCode::VendorRuntimeMissing, 0, format!("preload: {e}")))?;
    let [(device, device_pin), (platform, platform_pin)] = super::pins::RMSDK.sdk_files(sdk_dir);
    let modules = perfy_win::vendor::load_all(
        &[(&device, &device_pin), (&platform, &platform_pin)],
        install_dir,
    )
    .map_err(|e| Failure::new(refusal_reason(&e), 0, format!("{e}")))?;
    let get_platform = modules
        .get(1)
        .and_then(|m| GET_PLATFORM.iter().find_map(|name| m.proc_address(name)))
        .ok_or_else(|| Failure::new(ReasonCode::NotSupported, 0, "GetPlatform export not found"))?;
    Ok(LoadedSdk {
        // SAFETY: `get_platform` is Platform.dll's GetPlatform export (IPlatform& (void)) from a module the
        // vendor loader verified; the module stays loaded in `_modules`, which is dropped after `inner`.
        inner: unsafe { ShimSdk::new(get_platform) },
        install_dir: install_dir.to_owned(),
        verified: [device, platform],
        modules_seen: 0,
        _modules: modules,
    })
}

/// The channel of a real helper process (also the supervisor tests' helper process).
pub(super) struct PipeChannel(pub(super) perfy_win::helper::ChildChannel);

impl Channel for PipeChannel {
    fn send(&mut self, record: &[u8]) -> Result<(), String> {
        self.0.send(record).map_err(|e| e.to_string())
    }

    fn poll(&mut self) -> Result<Option<[u8; COMMAND_LEN]>, String> {
        let mut buf = [0u8; COMMAND_LEN];
        match self.0.poll_command(&mut buf).map_err(|e| e.to_string())? {
            perfy_win::helper::Poll::Command => Ok(Some(buf)),
            perfy_win::helper::Poll::Empty => Ok(None),
            perfy_win::helper::Poll::Closed => Err("the broker closed the channel".to_owned()),
        }
    }
}

/// The folder of this executable, without a `\\?\` prefix.
fn exe_dir() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.to_str()?;
    Some(dir.strip_prefix("\\\\?\\").unwrap_or(dir).to_owned())
}

/// The flag before the fields the CPU reports, as [`Reported::bits`] in decimal (item 304).
pub const REPORTED_FLAG: &str = "--reported";

/// The flag before the fields the broker un-learned for its process (item 304 follow-up review L3), as
/// [`Reported::bits`] in decimal; it follows [`REPORTED_FLAG`].
pub const UNLEARNED_FLAG: &str = "--unlearned";

/// The arguments of a helper start (after `--helper`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub sdk_dir: String,
    /// The fields the broker's earlier helpers found the CPU to report (item 304).
    pub reported: Reported,
    /// The fields the broker un-learned for its process: never reported again (item 304 follow-up review L3).
    pub unlearned: Reported,
}

/// Parses `rmsdk --sdk-dir <dir> [--reported <bits> [--unlearned <bits>]]` (the arguments after `--helper`): the SDK
/// folder, the fields the broker's earlier helpers found the CPU to report and those it un-learned (item 304; none when
/// a flag is absent). The bits are 1 to 5 decimal digits naming stored readings only ([`Reported::from_bits`]), and no
/// field is both reported and un-learned; anything else is a usage error.
pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let usage = || {
        "usage: perfy-broker --helper rmsdk --sdk-dir <the SDK's bin folder> [--reported <bits> [--unlearned <bits>]]"
            .to_owned()
    };
    let bits = |text: &String| {
        text.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| text.parse::<u16>().ok())
            .flatten()
            .filter(|_| (1..=5).contains(&text.len()))
            .and_then(Reported::from_bits)
            .ok_or_else(usage)
    };
    let (kind, flag, dir, reported, unlearned) = match args {
        [kind, flag, dir] => (kind, flag, dir, Reported::NONE, Reported::NONE),
        [kind, flag, dir, r_flag, r] if r_flag == REPORTED_FLAG => {
            (kind, flag, dir, bits(r)?, Reported::NONE)
        }
        [kind, flag, dir, r_flag, r, u_flag, u]
            if r_flag == REPORTED_FLAG && u_flag == UNLEARNED_FLAG =>
        {
            (kind, flag, dir, bits(r)?, bits(u)?)
        }
        _ => return Err(usage()),
    };
    if kind != "rmsdk" || flag != "--sdk-dir" || reported.minus(unlearned) != reported {
        return Err(usage());
    }
    super::settings::check_sdk_dir(dir)?;
    Ok(Args {
        sdk_dir: dir.clone(),
        reported,
        unlearned,
    })
}

/// `perfy-broker --helper ...`: returns the process exit code.
pub fn main(args: &[String]) -> u8 {
    let Ok(channel) = perfy_win::helper::ChildChannel::from_environment() else {
        eprintln!("perfy-broker --helper: started without the broker's channel");
        return exit::USAGE;
    };
    let mut channel = PipeChannel(channel);
    let clock = SystemClock;
    let mut out = Out {
        channel: &mut channel,
        clock: &clock,
        seq: 0,
    };
    let args = match parse_args(args) {
        Ok(parsed) => parsed,
        Err(e) => {
            let _ = out.status(State::Unavailable, Some(ReasonCode::NotSupported), 0, &e);
            return exit::USAGE;
        }
    };
    if !cfg!(feature = "rmsdk") {
        let _ = out.status(
            State::Unavailable,
            Some(ReasonCode::BuiltWithoutFeature),
            0,
            "perfy-broker was built without feature rmsdk",
        );
        return exit::BUILT_WITHOUT_FEATURE;
    }
    let Some(install_dir) = exe_dir() else {
        let _ = out.status(
            State::Unavailable,
            Some(ReasonCode::NotSupported),
            0,
            "no executable folder",
        );
        return exit::FAILED;
    };
    let mut sdk = match load(&args.sdk_dir, &install_dir) {
        Ok(sdk) => sdk,
        Err(f) => {
            let _ = out.failure(&f);
            return exit::FAILED;
        }
    };
    let mut pci = match PciMutex::production() {
        Ok(m) => m,
        Err(e) => {
            let _ = out.status(
                State::Unavailable,
                Some(ReasonCode::NotPresent),
                0,
                &format!("bus mutex: {e}"),
            );
            return exit::FAILED;
        }
    };
    run(
        &mut sdk,
        &mut channel,
        &clock,
        &mut pci,
        args.reported,
        args.unlearned,
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;

    /// The judgement of a helper whose CPU has reported no field yet (the first start of a broker process): a reading
    /// of 0 is dropped. The tests of item 304 call [`super::judge`] with the set they need.
    fn judge(sample: RmSample) -> Result<RmSample, Refusal> {
        super::judge(sample, Reported::NONE)
    }

    /// The loop of a helper started with no field reported (the first start of a broker process).
    fn run<S: Sdk, C: Channel, K: Clock, L: PciLock>(
        sdk: &mut S,
        channel: &mut C,
        clock: &K,
        lock: &mut L,
    ) -> u8 {
        super::run(sdk, channel, clock, lock, Reported::NONE, Reported::NONE)
    }

    /// Virtual time: `sleep` advances it.
    struct FakeClock {
        start: Instant,
        offset: Cell<Duration>,
    }

    impl FakeClock {
        fn new() -> FakeClock {
            FakeClock {
                start: Instant::now(),
                offset: Cell::new(Duration::ZERO),
            }
        }
        fn elapsed(&self) -> Duration {
            self.offset.get()
        }
    }

    impl Clock for FakeClock {
        fn now(&self) -> Instant {
            self.start + self.offset.get()
        }
        fn sleep(&self, d: Duration) {
            self.offset.set(self.offset.get() + d);
        }
        fn qpc(&self) -> u64 {
            u64::try_from(self.offset.get().as_micros()).unwrap()
        }
    }

    /// Records what the helper sends; hands out commands at given virtual times.
    struct FakeChannel<'a> {
        clock: &'a FakeClock,
        sent: Vec<(Duration, Record)>,
        commands: VecDeque<(Duration, Result<[u8; COMMAND_LEN], ()>)>,
        broken_after: Option<usize>,
    }

    impl<'a> FakeChannel<'a> {
        fn new(clock: &'a FakeClock) -> FakeChannel<'a> {
            FakeChannel {
                clock,
                sent: Vec::new(),
                commands: VecDeque::new(),
                broken_after: None,
            }
        }
        fn at(mut self, secs: f64, command: Command) -> Self {
            self.commands
                .push_back((Duration::from_secs_f64(secs), Ok(command.encode())));
            self
        }
        fn closed_at(mut self, secs: f64) -> Self {
            self.commands
                .push_back((Duration::from_secs_f64(secs), Err(())));
            self
        }
        fn states(&self) -> Vec<(State, Option<ReasonCode>)> {
            self.sent
                .iter()
                .filter_map(|(_, r)| match &r.body {
                    Body::Status(s) => Some((s.state, s.reason)),
                    _ => None,
                })
                .collect()
        }
        fn sample_times(&self) -> Vec<Duration> {
            self.sent
                .iter()
                .filter(|(_, r)| matches!(r.body, Body::Sample(_)))
                .map(|(t, _)| *t)
                .collect()
        }
    }

    impl Channel for FakeChannel<'_> {
        fn send(&mut self, record: &[u8]) -> Result<(), String> {
            if self.broken_after.is_some_and(|n| self.sent.len() >= n) {
                return Err("broken pipe".to_owned());
            }
            let r = Record::decode(record).map_err(|e| e.to_string())?;
            self.sent.push((self.clock.elapsed(), r));
            Ok(())
        }
        fn poll(&mut self) -> Result<Option<[u8; COMMAND_LEN]>, String> {
            match self.commands.front() {
                Some((at, _)) if *at <= self.clock.elapsed() => {}
                _ => return Ok(None),
            }
            match self.commands.pop_front().unwrap().1 {
                Ok(c) => Ok(Some(c)),
                Err(()) => Err("closed".to_owned()),
            }
        }
    }

    /// A scripted SDK: init results, read results (then a default sample), call counts.
    #[derive(Default)]
    struct FakeSdk {
        inits: RefCell<VecDeque<Result<(), Failure>>>,
        reads: VecDeque<Result<RmSample, ReadError>>,
        audits: VecDeque<Result<(), Failure>>,
        init_calls: u32,
        read_calls: u32,
        shutdowns: u32,
        audit_calls: u32,
        initialised: bool,
        /// A mutex name: each read records whether another thread finds it held.
        probe: Option<String>,
        held_during_read: Vec<bool>,
    }

    fn a_sample() -> RmSample {
        let mut raw = [-1.0; RmField::COUNT];
        raw[0] = 70.0;
        raw[2] = 200.0;
        RmSample::from_raw(16, &raw)
    }

    impl Sdk for FakeSdk {
        fn init(&mut self) -> Result<(), Failure> {
            self.init_calls += 1;
            let r = self.inits.borrow_mut().pop_front().unwrap_or(Ok(()));
            self.initialised = r.is_ok();
            r
        }
        fn read(&mut self) -> Result<RmSample, ReadError> {
            assert!(self.initialised, "read before init");
            self.read_calls += 1;
            if let Some(name) = self.probe.clone() {
                let held = std::thread::spawn(move || {
                    let m = perfy_win::busmutex::BusMutex::open(&name).unwrap().unwrap();
                    matches!(
                        m.wait(Duration::ZERO).unwrap(),
                        perfy_win::busmutex::Wait::TimedOut
                    )
                })
                .join()
                .unwrap();
                self.held_during_read.push(held);
            }
            self.reads.pop_front().unwrap_or_else(|| Ok(a_sample()))
        }
        fn shutdown(&mut self) {
            self.shutdowns += 1;
            self.initialised = false;
        }
        fn audit(&mut self) -> Result<(), Failure> {
            self.audit_calls += 1;
            self.audits.pop_front().unwrap_or(Ok(()))
        }
        fn evidence(&mut self) -> String {
            format!("init {}", self.init_calls)
        }
    }

    /// A PCI mutex nobody else holds.
    struct Free;

    impl PciLock for Free {
        fn with_pci<R>(&mut self, f: impl FnOnce() -> R) -> Result<R, String> {
            Ok(f())
        }
    }

    /// A PCI mutex another tool holds until `until` (virtual time); each failed wait takes LOCK_WAIT.
    struct HeldUntil<'a> {
        clock: &'a FakeClock,
        until: Duration,
    }

    impl PciLock for HeldUntil<'_> {
        fn with_pci<R>(&mut self, f: impl FnOnce() -> R) -> Result<R, String> {
            if self.clock.elapsed() < self.until {
                self.clock.sleep(LOCK_WAIT);
                return Err(r"Global\Access_PCI held for the whole wait".to_owned());
            }
            Ok(f())
        }
    }

    /// A `Local\perfy-test-...` mutex created by the test (kept open by the returned handle).
    fn test_mutex(tag: &str) -> (String, perfy_win::busmutex::BusMutex) {
        let me = perfy_win::token::process_user_sid().unwrap();
        let name = format!(
            r"Local\perfy-test-{}-{}-{tag}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let (m, created) =
            perfy_win::busmutex::BusMutex::create(&name, &format!("D:(A;;0x1F0001;;;{me})"))
                .unwrap();
        assert!(created);
        (name, m)
    }

    /// DEC-107 D3 B (SG5-F06): every GetCPUParameters runs while the PCI mutex is held, with the real mutex code
    /// on a test name. Before D3 B the helper took no mutex and another thread found it free during the read.
    #[test]
    fn os_each_read_holds_the_pci_mutex() {
        let (name, _keep) = test_mutex("pci");
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock).at(2.5, Command::Stop);
        let mut sdk = FakeSdk {
            probe: Some(name.clone()),
            ..FakeSdk::default()
        };
        let mut pci = PciMutex::injected(&name);
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut pci), exit::OK);
        assert_eq!(sdk.held_during_read, [true, true, true]);
        assert!(
            !channel
                .states()
                .contains(&(State::Unavailable, Some(ReasonCode::Contended)))
        );
        let m = perfy_win::busmutex::BusMutex::open(&name).unwrap().unwrap();
        assert!(
            matches!(
                m.wait(Duration::ZERO).unwrap(),
                perfy_win::busmutex::Wait::Acquired(_)
            ),
            "released after the run"
        );
    }

    /// DEC-107 D3 B: while another tool holds the PCI mutex no SDK call is made and no sample is sent; each
    /// skipped attempt is counted and retried after CONTENDED_RETRY; once it is released, samples resume.
    #[test]
    fn os_a_held_pci_mutex_skips_the_sample_and_retries() {
        let (name, _keep) = test_mutex("pci-held");
        let (tx, rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let other = name.clone();
        let holder = std::thread::spawn(move || {
            let m = perfy_win::busmutex::BusMutex::open(&other)
                .unwrap()
                .unwrap();
            let w = m.wait(Duration::from_secs(1)).unwrap();
            tx.send(()).unwrap();
            done_rx.recv().unwrap();
            drop(w);
        });
        rx.recv().unwrap();
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock).at(1.3, Command::Stop);
        let mut sdk = FakeSdk::default();
        let mut pci = PciMutex::injected(&name);
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut pci), exit::OK);
        assert_eq!(sdk.read_calls, 0);
        assert!(channel.sample_times().is_empty());
        // CR-R11-F01, item 495: Contended at the second skip in a row and again a period later (attempts at 0,
        // 0.25, 0.5, 0.75, 1.0 and 1.25 s, virtual time).
        let contended = (State::Unavailable, Some(ReasonCode::Contended));
        assert_eq!(
            channel.states(),
            [
                (State::Starting, None),
                (State::Running, None),
                contended,
                contended
            ]
        );
        // The count of skipped attempts travels in the detail (CR-R11-F02).
        let detail = channel
            .sent
            .iter()
            .rev()
            .find_map(|(_, r)| match &r.body {
                Body::Status(s) if s.reason == Some(ReasonCode::Contended) => {
                    Some(s.detail.clone())
                }
                _ => None,
            })
            .unwrap();
        assert!(detail.starts_with("6 skipped, "), "{detail}");
        done_tx.send(()).unwrap();
        holder.join().unwrap();

        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock).at(1.5, Command::Stop);
        let mut sdk = FakeSdk::default();
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut pci), exit::OK);
        assert_eq!(channel.sample_times().len(), 2);
        assert!(!channel.states().contains(&contended));
    }

    /// CR-R11-F01/F02 (BC-245): another tool holds the PCI mutex for 5 s. Before the fix the helper sent nothing
    /// while it skipped samples, so the broker's heartbeat (3 s) killed it as hung, and the skipped count went
    /// to a standard error that a detached helper does not have. Now a `Contended` status with the count goes
    /// out at the second skip in a row (item 495) and then once per period, no gap between records reaches the
    /// heartbeat, and the first sample after the hold is announced by `Running`.
    #[test]
    fn a_pci_mutex_held_for_5_s_is_reported_as_contended_within_the_heartbeat() {
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock).at(8.0, Command::Stop);
        let mut sdk = FakeSdk::default();
        let mut lock = HeldUntil {
            clock: &clock,
            until: Duration::from_secs(5),
        };
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut lock), exit::OK);
        let heartbeat = crate::broker::supervisor::Timings::PRODUCTION.heartbeat;
        let times: Vec<Duration> = channel.sent.iter().map(|(t, _)| *t).collect();
        let longest = times.windows(2).map(|w| w[1] - w[0]).max().unwrap();
        assert!(longest < heartbeat, "a gap of {longest:?} between records");
        let contended = (State::Unavailable, Some(ReasonCode::Contended));
        let states = channel.states();
        assert_eq!(
            states[..2],
            [(State::Starting, None), (State::Running, None)]
        );
        assert!(
            states[2..states.len() - 1].iter().all(|s| *s == contended),
            "{states:?}"
        );
        assert!(
            states.len() >= 2 + 5,
            "one Contended per period: {states:?}"
        );
        assert_eq!(states.last(), Some(&(State::Running, None)));
        let last_detail = channel
            .sent
            .iter()
            .rev()
            .find_map(|(_, r)| match &r.body {
                Body::Status(s) if s.reason == Some(ReasonCode::Contended) => {
                    Some(s.detail.clone())
                }
                _ => None,
            })
            .unwrap();
        assert!(
            last_detail.ends_with(r" skipped, Global\Access_PCI held for the whole wait"),
            "{last_detail}"
        );
        assert!(sdk.read_calls >= 3, "samples resume after the hold");
        // The first sample after the hold follows the Running status.
        let running_again = channel
            .sent
            .iter()
            .rposition(|(_, r)| matches!(&r.body, Body::Status(s) if s.state == State::Running))
            .unwrap();
        assert!(matches!(
            channel.sent[running_again + 1].1.body,
            Body::Sample(_)
        ));
    }

    /// Item 495 (BC-351): another tool holds the PCI mutex for the first attempt only, and the retry 250 ms later
    /// takes it. Before the fix that skip sent `Unavailable{Contended}` and the sample `Running`: with a board
    /// vendor's service holding the mutex about every 2.5 s, about 2 900 status records an hour went to the broker
    /// and its state events. A skip the retry recovers is now a late sample, with no status.
    #[test]
    fn a_skip_that_its_retry_recovers_sends_no_status() {
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock).at(3.0, Command::Stop);
        let mut sdk = FakeSdk::default();
        let mut lock = HeldUntil {
            clock: &clock,
            until: Duration::from_millis(50),
        };
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut lock), exit::OK);
        assert_eq!(
            channel.states(),
            [(State::Starting, None), (State::Running, None)]
        );
    }

    /// The count comes first, so it survives the cut to DETAIL_LEN characters.
    #[test]
    fn the_contended_detail_keeps_its_count_within_the_wire_limit() {
        let d = contended_detail(r"Global\Access_PCI held for the whole wait", 123_456);
        assert!(d.len() <= perfy_wire::broker::DETAIL_LEN, "{d}");
        let wire = Status::new(
            State::Unavailable,
            Some(ReasonCode::Contended),
            0,
            &contended_detail(
                r"Global\Access_PCI wait failed: a long operating-system message",
                u64::MAX,
            ),
        );
        assert!(
            wire.detail.starts_with(&format!("{} skipped, ", u64::MAX)),
            "{}",
            wire.detail
        );
    }

    fn transient(fatal: bool) -> ReadError {
        ReadError {
            fatal,
            code: 1,
            detail: "x".to_owned(),
        }
    }

    /// Sequence and rate: Starting, Running, then one sample per second at most, until Stop; the audit runs
    /// after the initialisation and after the last call; the SDK is un-initialised.
    #[test]
    fn the_helper_reports_running_then_samples_at_most_once_per_second() {
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock).at(5.5, Command::Stop);
        let mut sdk = FakeSdk::default();
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::OK);
        assert_eq!(
            channel.states(),
            [(State::Starting, None), (State::Running, None)]
        );
        let times = channel.sample_times();
        assert_eq!(times.len(), 6, "{times:?}");
        for pair in times.windows(2) {
            assert!(pair[1] - pair[0] >= MIN_PERIOD, "{times:?}");
        }
        assert_eq!((sdk.audit_calls, sdk.shutdowns), (2, 1));
        let seqs: Vec<u64> = channel.sent.iter().map(|(_, r)| r.seq).collect();
        assert_eq!(
            seqs,
            (0..8).collect::<Vec<u64>>(),
            "one sequence per stream"
        );
        assert!(channel.sent.iter().all(|(_, r)| r.source == Source::Rmsdk));
    }

    /// SG3B-F05: each Running carries the evidence of that initialisation.
    #[test]
    fn running_carries_the_evidence_of_its_initialisation() {
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock)
            .at(1.5, Command::Resume)
            .at(3.5, Command::Stop);
        let mut sdk = FakeSdk::default();
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::OK);
        let details: Vec<String> = channel
            .sent
            .iter()
            .filter_map(|(_, r)| match &r.body {
                Body::Status(s) if s.state == State::Running => Some(s.detail.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(details, ["init 1", "init 2"]);
    }

    /// SG3B-F05: the evidence text names the privileges left in the token (removed ones left out) and fits a
    /// status detail; an unreadable token says so.
    #[test]
    fn the_evidence_names_the_remaining_privileges() {
        let token = perfy_win::process::TokenDump {
            user: "S-1-5-18".to_owned(),
            groups: Vec::new(),
            privileges: vec![
                ("SeChangeNotifyPrivilege".to_owned(), 3),
                ("SeDebugPrivilege".to_owned(), 0x4),
            ],
            elevated: true,
            elevation_type: 1,
            integrity: None,
            session_id: 0,
        };
        let e = evidence(123, Some(&token));
        assert_eq!(e, "modules=123; privileges=SeChangeNotifyPrivilege");
        assert!(e.len() <= perfy_wire::broker::DETAIL_LEN);
        assert_eq!(evidence(7, None), "modules=7; privileges=unreadable");
    }

    #[test]
    fn a_failed_initialisation_is_reported_with_its_reason() {
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock);
        let mut sdk = FakeSdk::default();
        sdk.inits.borrow_mut().push_back(Err(Failure::new(
            ReasonCode::NotSupported,
            3,
            "Init returned false",
        )));
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::FAILED);
        assert_eq!(
            channel.states(),
            [
                (State::Starting, None),
                (State::Unavailable, Some(ReasonCode::NotSupported))
            ]
        );
        assert_eq!(sdk.read_calls, 0);
    }

    /// SG1A-F04: a foreign module after the initialisation fails the helper before any sample.
    #[test]
    fn a_foreign_module_after_initialisation_stops_the_helper() {
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock);
        let mut sdk = FakeSdk::default();
        sdk.audits.push_back(Err(Failure::new(
            ReasonCode::UnsafeDirectoryAcl,
            0,
            "module audit: foreign module",
        )));
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::FAILED);
        assert_eq!(sdk.read_calls, 0);
        assert_eq!(
            channel.states()[1],
            (State::Unavailable, Some(ReasonCode::UnsafeDirectoryAcl))
        );
    }

    /// SG3A-F06: the modules are audited every 10 minutes while the helper samples; a foreign module found then
    /// ends the helper with its reason, and no sample follows it.
    #[test]
    fn the_modules_are_audited_while_sampling() {
        let clock = FakeClock::new();
        let stop = AUDIT_EVERY.as_secs_f64() * 2.0 + 30.0;
        let mut channel = FakeChannel::new(&clock).at(stop, Command::Stop);
        let mut sdk = FakeSdk::default();
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::OK);
        assert_eq!(
            sdk.audit_calls, 4,
            "after init, twice while sampling, after the last call"
        );

        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock).at(stop, Command::Stop);
        let mut sdk = FakeSdk::default();
        sdk.audits.push_back(Ok(()));
        sdk.audits.push_back(Err(Failure::new(
            ReasonCode::UnsafeDirectoryAcl,
            0,
            "module audit: foreign module",
        )));
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::FAILED);
        assert_eq!(
            channel.states()[2],
            (State::Unavailable, Some(ReasonCode::UnsafeDirectoryAcl))
        );
        let last = *channel.sample_times().last().unwrap();
        assert!(
            last < AUDIT_EVERY + MIN_PERIOD,
            "a sample after the failed audit: {last:?}"
        );
    }

    /// Resume: the SDK is un-initialised and initialised again, Running is reported again, and the first
    /// read after it waits a full period.
    #[test]
    fn resume_initialises_the_sdk_again() {
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock)
            .at(2.05, Command::Resume)
            .at(4.5, Command::Stop);
        let mut sdk = FakeSdk::default();
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::OK);
        assert_eq!(sdk.init_calls, 2);
        assert_eq!(sdk.shutdowns, 2, "once for the resume, once at the end");
        assert_eq!(
            channel.states(),
            [
                (State::Starting, None),
                (State::Running, None),
                (State::Starting, None),
                (State::Running, None)
            ]
        );
        let times = channel.sample_times();
        assert!(
            times
                .iter()
                .all(|t| *t < Duration::from_secs_f64(2.05) || *t >= Duration::from_secs_f64(3.05)),
            "{times:?}"
        );
    }

    #[test]
    fn a_fatal_read_stops_the_helper_and_transient_ones_are_counted() {
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock);
        let mut sdk = FakeSdk::default();
        sdk.reads.push_back(Ok(a_sample()));
        sdk.reads.push_back(Err(transient(true)));
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::FAILED);
        assert_eq!(sdk.read_calls, 2);
        assert_eq!(
            channel.states().last(),
            Some(&(State::Unavailable, Some(ReasonCode::Transient)))
        );

        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock).at(30.0, Command::Stop);
        let mut sdk = FakeSdk::default();
        sdk.reads.push_back(Err(transient(false)));
        sdk.reads.push_back(Ok(a_sample()));
        for _ in 0..MAX_READ_FAILURES {
            sdk.reads.push_back(Err(transient(false)));
        }
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::FAILED);
        assert_eq!(sdk.read_calls, 2 + MAX_READ_FAILURES);
        let states = channel.states();
        assert_eq!(
            states[2..4],
            [
                (State::Unavailable, Some(ReasonCode::Transient)),
                (State::Running, None)
            ],
            "a good read after a failed one reports Running again"
        );
    }

    /// The place of `field` in a raw record ([`RmField::ALL`] order).
    fn at(field: RmField) -> usize {
        RmField::ALL
            .iter()
            .position(|f| *f == field)
            .expect("a field")
    }

    /// #152: the record of 2026-11-06 (after AMD Software's own SDK client had run): success, a PPT limit of
    /// 0.2 W, TDC and HTC limits of 0, every value 0, the EDC limit 193.3.
    fn the_record_of_2026_11_06() -> RmSample {
        let mut raw = [0.0; RmField::COUNT];
        raw[at(RmField::PptLimit)] = 0.2;
        raw[at(RmField::EdcLimit)] = 193.3;
        raw[at(RmField::Temperature)] = -1.0;
        RmSample::from_raw(16, &raw)
    }

    /// The limits of the record of 2026-11-06 beside a reading that is not 0: a Tctl of 47.875 °C.
    fn a_record_with_limits_no_cpu_has() -> RmSample {
        let mut raw = [-1.0; RmField::COUNT];
        raw[at(RmField::PptLimit)] = 0.2;
        raw[at(RmField::TdcLimit)] = 0.0;
        raw[at(RmField::EdcLimit)] = 193.3;
        raw[at(RmField::HtcLimit)] = 0.0;
        raw[at(RmField::Temperature)] = 47.875;
        RmSample::from_raw(16, &raw)
    }

    /// #152 (BC-2909): a record with a limit no CPU has beside a reading is never sent as a sample: it is a failed
    /// read with the limit named, and repeated ones end the helper as other failed reads do; a good record after one
    /// reports Running again.
    #[test]
    fn a_record_with_impossible_limits_is_a_failed_read_not_a_sample() {
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock).at(30.0, Command::Stop);
        let mut sdk = FakeSdk::default();
        sdk.reads.push_back(Ok(a_record_with_limits_no_cpu_has()));
        sdk.reads.push_back(Ok(a_sample()));
        for _ in 0..MAX_READ_FAILURES {
            sdk.reads.push_back(Ok(a_record_with_limits_no_cpu_has()));
        }
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::FAILED);
        assert_eq!(
            channel.sample_times().len(),
            1,
            "only the plausible record is a sample"
        );
        let details: Vec<String> = channel
            .sent
            .iter()
            .filter_map(|(_, r)| match &r.body {
                Body::Status(s) if s.reason == Some(ReasonCode::Transient) => {
                    Some(s.detail.clone())
                }
                _ => None,
            })
            .collect();
        assert!(
            details
                .first()
                .is_some_and(|d| d.contains("not readings") && d.contains("PPT limit 0.2 W")),
            "{details:?}"
        );
        // Review L2: the good record after the first failed one reports Running again (not only the start's).
        let states = channel.states();
        let first_failure = states
            .iter()
            .position(|s| *s == (State::Unavailable, Some(ReasonCode::Transient)))
            .expect("a failed read");
        assert!(
            states[first_failure..].contains(&(State::Running, None)),
            "{states:?}"
        );
    }

    /// #152: what is refused (a PPT limit below 1, or two limits below 1), what is kept with the one bad limit
    /// dropped (review M1: a CPU reporting a limit it does not have as 0), and what passes: absent limits (-1), a
    /// handheld's few watts, real desktop limits. The detail fits the wire's 64 printable ASCII characters.
    #[test]
    fn a_record_is_refused_on_a_low_ppt_limit_or_two_low_limits() {
        assert_eq!(judge(a_sample()), Ok(a_sample()), "PPT limit 200 W");
        let none = RmSample::from_raw(4, &[-1.0; RmField::COUNT]);
        assert_eq!(judge(none.clone()), Ok(none));
        let with = |pairs: &[(RmField, f64)]| {
            let mut raw = [-1.0; RmField::COUNT];
            raw[at(RmField::Temperature)] = 60.0;
            for (field, value) in pairs {
                raw[at(*field)] = *value;
            }
            RmSample::from_raw(8, &raw)
        };
        for (pairs, refused) in [
            (vec![(RmField::PptLimit, 9.0)], false),
            // 0.94 W is stored as 0.9 W, and so is 0.95 W (0.95 / 0.1 is 9.4999... in binary floating point, and the
            // SDK's f32 0.95 is 0.94999999); a limit above 0.95 W, from the next f32 (0.95000005 W) on, is stored as
            // 1.0 W (integration security review I1).
            (vec![(RmField::PptLimit, 0.94)], true),
            (vec![(RmField::PptLimit, 0.95)], true),
            (
                vec![(RmField::PptLimit, f64::from(0.95_f32.next_up()))],
                false,
            ),
            (vec![(RmField::PptLimit, -3.0e38)], true),
            (
                vec![(RmField::TdcLimit, 0.0), (RmField::HtcLimit, 0.0)],
                true,
            ),
            (
                vec![(RmField::HtcLimit, 95.0), (RmField::PptLimit, 200.0)],
                false,
            ),
        ] {
            let judged = judge(with(&pairs));
            assert_eq!(judged.is_err(), refused, "{pairs:?}: {judged:?}");
            if let Err(refusal) = judged {
                assert!(matches!(refusal, Refusal::LowLimit(..)), "{refusal:?}");
                let detail = refusal_detail(&refusal);
                assert!(
                    detail.len() <= perfy_wire::broker::DETAIL_LEN && detail.is_ascii(),
                    "{detail}"
                );
                assert!(detail.ends_with(')'), "{detail}");
            }
        }
        // One other limit from 0 to below 1: dropped, the rest kept; below 0, refused (item 305).
        assert_eq!(
            judge(with(&[
                (RmField::HtcLimit, -5.0),
                (RmField::PptLimit, 200.0)
            ])),
            Err(Refusal::NegativeLimit(rmsdk::Field::HtcLimit, -5.0))
        );
        for low in [0.0, 0.5] {
            let kept = judge(with(&[
                (RmField::HtcLimit, low),
                (RmField::PptLimit, 200.0),
            ]))
            .expect("kept");
            assert_eq!(kept.get(RmField::HtcLimit), None, "{low}");
            assert_eq!(kept.get(RmField::PptLimit), Some(200.0));
            assert_eq!(kept.get(RmField::Temperature), Some(60.0));
        }
    }

    /// A record of the given fields, the others absent (-1).
    fn record_of(pairs: &[(RmField, f64)]) -> RmSample {
        let mut raw = [-1.0; RmField::COUNT];
        for (field, value) in pairs {
            raw[at(*field)] = *value;
        }
        RmSample::from_raw(16, &raw)
    }

    /// Item 301 (DEC-217): a limit above the ceiling of its unit refuses the record whose other values are readings, as
    /// the store's repair refuses it: the limits the SDK failure of item 292 stored (an EDC limit of 9.8e8 A, a PPT
    /// limit of 7.8e8 W) and those stored beside other values on 2026-11-06 (a TDC limit of 5.0e4 A, an EDC limit of
    /// 1.8e6 A), and a cHTC limit of 250 °C, each beside readings that are not 0, alone and all together. Item 292
    /// review L3 dropped them and kept the readings; a TDC limit of 3 910.9 A, which its ceiling of 3 000 A dropped,
    /// is a limit of the record now (the ceilings are ten times the highest setting found).
    #[test]
    fn a_limit_above_the_ceiling_of_its_unit_refuses_the_record() {
        let observed = [
            (RmField::EdcLimit, 983_112_450.0),
            (RmField::PptLimit, 7.8e8),
            (RmField::TdcLimit, 5.0e4),
            (RmField::EdcLimit, 1.8e6),
            (RmField::HtcLimit, 250.0),
        ];
        let readings = [(RmField::Temperature, 47.875), (RmField::PptValue, 45.5)];
        let records = observed
            .iter()
            .map(|limit| vec![*limit])
            .chain([observed[..2].to_vec(), observed[2..].to_vec()]);
        for limits in records {
            let judged = judge(record_of(
                &[readings.as_slice(), limits.as_slice()].concat(),
            ));
            let Err(refusal) = judged else {
                panic!("{limits:?}: {judged:?}");
            };
            assert!(matches!(refusal, Refusal::HighLimit(..)), "{refusal:?}");
            assert!(
                refusal_detail(&refusal).ends_with(" too high)"),
                "{refusal:?}"
            );
        }
        let kept = judge(record_of(
            &[readings.as_slice(), &[(RmField::TdcLimit, 3_910.9)]].concat(),
        ))
        .expect("kept");
        assert_eq!(
            kept.get(RmField::TdcLimit).map(f64::from),
            Some(f64::from(3_910.9_f32))
        );
    }

    /// Item 301 review F1: every limit up to the ceiling of its unit is kept: a limit at its ceiling, the values
    /// reported for PBO limits set to "Motherboard" (PPT 1 000 W, TDC and EDC 540 A; unverified here), and a desktop
    /// CPU's own limits.
    #[test]
    fn limits_up_to_the_ceiling_of_their_unit_are_kept() {
        for (field, value) in [
            (RmField::PptLimit, rmsdk::MAX_LIMIT_W),
            (RmField::TdcLimit, rmsdk::MAX_LIMIT_A),
            (RmField::EdcLimit, rmsdk::MAX_LIMIT_A),
            (RmField::HtcLimit, rmsdk::MAX_LIMIT_C),
            (RmField::PptLimit, 1_000.0),
            (RmField::TdcLimit, 540.0),
            (RmField::EdcLimit, 540.0),
            (RmField::PptLimit, 200.0),
            (RmField::TdcLimit, 160.0),
            (RmField::EdcLimit, 225.0),
            (RmField::HtcLimit, 95.0),
        ] {
            let judged =
                judge(record_of(&[(RmField::Temperature, 47.875), (field, value)])).expect("kept");
            assert_eq!(judged.get(field).map(f64::from), Some(value), "{field:?}");
        }
    }

    /// The fields of `kind` in the record's order, as the broker names them.
    fn fields_of(kind: rmsdk::Kind) -> Vec<RmField> {
        RmField::ALL
            .into_iter()
            .zip(rmsdk::FIELDS)
            .filter(|(_, f)| f.kind() == kind)
            .map(|(field, _)| field)
            .collect()
    }

    /// Item 292 review I2 and follow-up review I-5, on the judgement's own classes (item 301): the limits are the PPT,
    /// TDC, EDC and cHTC limits, the clock settings the fabric clock and the highest core clock, as sensors.md §3.4
    /// documents (`fFCLKP0Freq`, `fCCLK_Fmax`), and the readings every other field. Fixed here, not taken from the
    /// judgement, since moving a reading into the clock settings would change which records are skipped.
    #[test]
    fn the_judgement_classes_each_field_of_the_record() {
        assert_eq!(
            fields_of(rmsdk::Kind::Limit),
            [
                RmField::PptLimit,
                RmField::TdcLimit,
                RmField::EdcLimit,
                RmField::HtcLimit
            ]
        );
        assert_eq!(
            fields_of(rmsdk::Kind::Setting),
            [RmField::FclkFreq, RmField::CclkFmax]
        );
        assert_eq!(fields_of(rmsdk::Kind::Reading).len(), RmField::COUNT - 6);
    }

    /// Item 292 (D4): the five kinds of record stored from 2026-11-08 to 2026-11-10 (`perfy export` of the CPU
    /// series; the collector stores 10 of the 16 fields, and a stored field not listed here was absent): in runs of
    /// up to 21 minutes, `GetCPUParameters` returned success with Tctl 0 °C, PPT 0 W, TDC and EDC 0 A and core
    /// voltage 0 V, or some of them, in two kinds beside an EDC limit of 9.8e8 A or a TDC limit of 3 910.9 A; the
    /// 7-day CPU temperature chart fell to 0 °C.
    fn the_records_of_2026_11_08_to_10() -> [Vec<(RmField, f64)>; 5] {
        [
            vec![
                (RmField::Temperature, 0.0),
                (RmField::PptValue, 0.0),
                (RmField::TdcValue, 0.0),
                (RmField::EdcValue, 0.0),
                (RmField::PeakCoreVoltage, 0.0),
            ],
            vec![(RmField::PeakCoreVoltage, 0.0)],
            vec![
                (RmField::Temperature, 0.0),
                (RmField::EdcLimit, 983_112_450.0),
            ],
            vec![
                (RmField::Temperature, 0.0),
                (RmField::TdcValue, 0.0),
                (RmField::EdcValue, 0.0),
            ],
            vec![(RmField::Temperature, 0.0), (RmField::TdcLimit, 3_910.9)],
        ]
    }

    /// What the six fields the collector does not store may have held in those records: nothing (absent); 0 (not
    /// filled); the clock settings filled (fabric clock 2 000 MHz, highest core clock 5 700 MHz) beside the four
    /// readings at 0, or beside the four readings absent.
    fn the_fields_not_stored() -> [Vec<(RmField, f64)>; 4] {
        let readings = |v: f64| {
            [
                RmField::AvgCoreVoltage,
                RmField::PeakSpeed,
                RmField::VddPower,
                RmField::SocPower,
            ]
            .map(|f| (f, v))
        };
        let clocks = |fclk: f64, cclk: f64| [(RmField::FclkFreq, fclk), (RmField::CclkFmax, cclk)];
        [
            Vec::new(),
            [readings(0.0).as_slice(), clocks(0.0, 0.0).as_slice()].concat(),
            [
                readings(0.0).as_slice(),
                clocks(2_000.0, 5_700.0).as_slice(),
            ]
            .concat(),
            clocks(2_000.0, 5_700.0).to_vec(),
        ]
    }

    /// Every kind of record of 2026-11-08 to 2026-11-10 with every content of the fields the store does not show.
    fn every_record_of_2026_11_08_to_10() -> Vec<RmSample> {
        let mut records = Vec::new();
        for stored in the_records_of_2026_11_08_to_10() {
            for not_stored in the_fields_not_stored() {
                records.push(record_of(
                    &[stored.as_slice(), not_stored.as_slice()].concat(),
                ));
            }
        }
        records
    }

    /// A record with every reading and clock setting 0 but `field`, which reads `value`, and a PPT limit of 200 W.
    fn zeros_but(field: RmField, value: f64) -> RmSample {
        let mut raw = [-1.0; RmField::COUNT];
        for f in [
            fields_of(rmsdk::Kind::Reading),
            fields_of(rmsdk::Kind::Setting),
        ]
        .concat()
        {
            raw[at(f)] = 0.0;
        }
        raw[at(RmField::PptLimit)] = 200.0;
        raw[at(field)] = value;
        RmSample::from_raw(16, &raw)
    }

    /// Item 292 (D4, BC-2909): a record whose every reading present is 0 is not readings, whatever its limits and its
    /// clock settings: every record of 2026-11-08 to 2026-11-10, whatever the fields the store does not show held, is
    /// refused as unfilled (the helper skips it, review L1), and so is a record of zeros with a clock setting filled;
    /// the detail fits the wire. Follow-up review I-2: low limits too, the record of #152 (2026-11-06) and the records
    /// of zeros with a PPT limit or two limits below 1, which were failed reads before the fix.
    #[test]
    fn a_record_whose_every_reading_is_0_is_refused() {
        let mut records = every_record_of_2026_11_08_to_10();
        records.extend(
            fields_of(rmsdk::Kind::Setting)
                .into_iter()
                .map(|f| zeros_but(f, 2_000.0)),
        );
        records.push(the_record_of_2026_11_06());
        // Every reading and clock setting 0, a PPT limit of 0.2 W.
        records.push(zeros_but(RmField::PptLimit, 0.2));
        records.push(record_of(&[
            (RmField::Temperature, 0.0),
            (RmField::TdcLimit, 0.0),
            (RmField::HtcLimit, 0.0),
        ]));
        for record in records {
            assert_eq!(judge(record.clone()), Err(Refusal::Unfilled), "{record:?}");
        }
        let detail = refusal_detail(&Refusal::Unfilled);
        assert!(detail.contains("not readings"), "{detail}");
        assert!(
            detail.len() <= perfy_wire::broker::DETAIL_LEN && detail.is_ascii(),
            "{detail}"
        );
        // A record without any reading present (every field -1) is not judged by its readings (#152).
        let none = RmSample::from_raw(4, &[-1.0; RmField::COUNT]);
        assert_eq!(judge(none.clone()), Ok(none));
    }

    /// Item 292 review I1: the detail of every refusal starts with [`NOT_READINGS`]: limits no CPU has (#152: a low
    /// PPT limit, a huge negative one, two low limits, the limits of the record of 2026-11-06 beside a reading), every
    /// record of zeros (the record of 2026-11-06 itself and those of 2026-11-08 to 2026-11-10), and (item 301) a limit
    /// above its ceiling and a reading outside its range.
    #[test]
    fn every_refusal_detail_starts_with_the_prefix_the_staged_steps_allow() {
        let refused = [
            record_of(&[(RmField::PptLimit, 0.94)]),
            record_of(&[(RmField::PptLimit, -3.0e38)]),
            record_of(&[(RmField::TdcLimit, 0.0), (RmField::HtcLimit, 0.0)]),
            a_record_with_limits_no_cpu_has(),
            the_record_of_2026_11_06(),
            record_of(&[(RmField::Temperature, 47.875), (RmField::EdcLimit, 1.8e6)]),
            record_of(&[(RmField::Temperature, 47.875), (RmField::SocVoltage, 2.34)]),
        ]
        .into_iter()
        .chain(every_record_of_2026_11_08_to_10());
        let tctl = Reported::NONE.with(rmsdk::Field::Temperature);
        let mut kinds = [0; 6];
        for (record, reported) in refused.map(|r| (r, Reported::NONE)).chain([
            (a_ppt_beside_zeros(), tctl),
            (
                record_of(&[(RmField::Temperature, 47.875), (RmField::TdcLimit, -2.0)]),
                Reported::NONE,
            ),
        ]) {
            let refusal = super::judge(record.clone(), reported).expect_err("refused");
            kinds[match refusal {
                Refusal::LowLimit(..) => 0,
                Refusal::Unfilled => 1,
                Refusal::HighLimit(..) => 2,
                Refusal::OutOfRange(..) => 3,
                Refusal::Zero(..) => 4,
                Refusal::NegativeLimit(..) => 5,
            }] += 1;
            assert!(
                refusal_detail(&refusal).starts_with(NOT_READINGS),
                "{record:?}: {refusal:?}"
            );
        }
        assert_eq!(kinds, [4, 21, 1, 1, 1, 1], "every kind of refusal");
    }

    /// Item 292 review I1: the staged steps allow a refusal after a verified start by the state event the broker
    /// writes for it, "rmsdk: Unavailable (Transient): " and the detail: the module lists that start with
    /// [`NOT_READINGS`], so a change of the prefix here that the module misses fails here. The prefix is [`CALL`] and
    /// the judgement's own.
    #[test]
    fn the_staged_steps_allow_the_refusals_by_their_prefix() {
        let module = include_str!("../../../../scripts/admin/PerfyAdmin.psm1");
        let allowed = format!("'rmsdk: Unavailable (Transient): {NOT_READINGS}'");
        assert!(module.contains(&allowed), "{allowed}");
        assert_eq!(NOT_READINGS, format!("{CALL}{}", rmsdk::NOT_READINGS));
    }

    /// Item 292 review I1, the other prefix of the same list: the staged steps allow an SDK status after a verified
    /// start by "rmsdk: Unavailable (Transient): GetCPUParameters: Sdk(", the state event of the read error the
    /// helper gives for `ShimError::Sdk`; the state event of a structured exception, a fatal read, does not start
    /// with it, so it still fails the steps.
    #[test]
    fn the_staged_steps_allow_an_sdk_status_and_not_an_exception() {
        use crate::rmsdk::ShimError;
        let module = include_str!("../../../../scripts/admin/PerfyAdmin.psm1");
        let allowed = "rmsdk: Unavailable (Transient): GetCPUParameters: Sdk(";
        assert!(module.contains(&format!("'{allowed}'")), "{allowed}");
        let event = |e: &ReadError| format!("rmsdk: Unavailable (Transient): {}", e.detail);
        let sdk = read_error(ShimError::Sdk(-1));
        assert!(!sdk.fatal && event(&sdk).starts_with(allowed), "{sdk:?}");
        let seh = read_error(ShimError::Seh(0xc000_0005));
        assert!(seh.fatal && !event(&seh).starts_with(allowed), "{seh:?}");
    }

    /// Item 292 follow-up review L-2: the staged steps wait for a newest state of records of zeros, then record it
    /// with the note that no reading is proven (`Test-PerfyEvidenceUnfilled`): "rmsdk: Unavailable (Transient): " and
    /// ZEROS, then ")" (a skipped record) or " for <n> s)" (the end of a run at its bound). The module holds that
    /// text, and both details have those forms, so a change here that the module misses fails here.
    #[test]
    fn the_staged_steps_know_the_states_of_the_records_of_zeros() {
        let module = include_str!("../../../../scripts/admin/PerfyAdmin.psm1");
        let state = format!("'rmsdk: Unavailable (Transient): {ZEROS}'");
        assert!(module.contains(&state), "{state}");
        assert_eq!(UNFILLED, format!("{ZEROS})"));
        assert_eq!(UNFILLED, format!("{CALL}{}", Refusal::Unfilled.detail()));
        assert_eq!(
            unfilled_end(),
            format!("{ZEROS} for {} s)", UNFILLED_LIMIT.as_secs())
        );
        for detail in [UNFILLED.to_owned(), unfilled_end()] {
            assert!(detail.starts_with(NOT_READINGS), "{detail}");
            assert!(
                detail.len() <= perfy_wire::broker::DETAIL_LEN && detail.is_ascii(),
                "{detail}"
            );
        }
    }

    /// Item 301: the staged steps treat the records skipped for a value outside its range as the records of zeros
    /// (`Test-PerfyEvidenceUnfilled`): the module holds the start of the end of a run of them, [`OUT_OF_RANGE`], and
    /// the pattern of a record's state, the field, its value and one of the judgement's units, `too high` after a
    /// limit above its ceiling (`$script:PerfyOutOfRangeRecord`). Every status the helper can send for such a record,
    /// for every field and absurd values, fits the wire, starts with [`NOT_READINGS`], and has that form; a limit
    /// below 1 beside readings (#152, a failed read) has the form of a limit without `too high`.
    #[test]
    fn the_staged_steps_know_the_states_of_the_records_out_of_range() {
        let module = include_str!("../../../../scripts/admin/PerfyAdmin.psm1");
        let state = format!("'rmsdk: Unavailable (Transient): {OUT_OF_RANGE}'");
        assert!(module.contains(&state), "{state}");
        let pattern = module
            .lines()
            .find_map(|line| line.strip_prefix("$script:PerfyOutOfRangeRecord = '"))
            .expect("the pattern of a record out of range");
        let units = "(?:C|W|A|V|MHz)";
        assert!(
            pattern.contains(" limit ")
                && pattern.contains(rmsdk::TOO_HIGH.trim_start())
                && pattern.contains(&format!(
                    "(?:TDC|EDC|HTC) limit [^ ()]+ [A-Za-z]+{}",
                    rmsdk::BELOW_0
                ))
                && pattern.contains(units),
            "{pattern}"
        );
        assert_eq!(
            out_of_range_end(),
            format!("{OUT_OF_RANGE} for {} s)", UNFILLED_LIMIT.as_secs())
        );
        let values = [
            0.5,
            -40.125,
            2.34,
            3_000.1,
            9_999.9,
            1.0e4,
            -3.4e38,
            3.4e38,
            f64::MAX,
            f64::MIN,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ];
        let mut details = vec![out_of_range_end()];
        for field in rmsdk::FIELDS {
            assert!(
                units
                    .trim_start_matches("(?:")
                    .trim_end_matches(')')
                    .split('|')
                    .any(|u| u == field.unit()),
                "{field:?}: unit {}",
                field.unit()
            );
            for value in values {
                let mut refusals = if field.kind() == rmsdk::Kind::Limit {
                    vec![
                        Refusal::HighLimit(field, value),
                        Refusal::LowLimit(field, value),
                        Refusal::NegativeLimit(field, value),
                    ]
                } else {
                    vec![Refusal::OutOfRange(field, value)]
                };
                // Item 304: a reading of 0 in a field the CPU reports has the form of a reading out of its range.
                if Reported::can_hold(field) {
                    refusals.push(Refusal::Zero(field));
                }
                for refusal in refusals {
                    let detail = refusal_detail(&refusal);
                    let rest = detail.strip_prefix(NOT_READINGS).unwrap_or_default();
                    // A limit refused on the skip path is marked (`too high`, item 305: `below 0`); a limit below
                    // 1 beside readings (#152, a failed read) is not.
                    let (named, mark) = match refusal {
                        Refusal::HighLimit(..) => (true, Some(rmsdk::TOO_HIGH)),
                        Refusal::NegativeLimit(..) => (true, Some(rmsdk::BELOW_0)),
                        Refusal::LowLimit(..) => (true, None),
                        _ => (false, None),
                    };
                    assert_eq!(rest.contains(" limit "), named, "{detail}");
                    assert_eq!(
                        rest.ends_with(" too high)"),
                        mark == Some(rmsdk::TOO_HIGH),
                        "{detail}"
                    );
                    assert_eq!(
                        rest.ends_with(" below 0)"),
                        mark == Some(rmsdk::BELOW_0),
                        "{detail}"
                    );
                    assert!(
                        rest.ends_with(&format!(" {})", field.unit())) || mark.is_some(),
                        "{detail}"
                    );
                    details.push(detail);
                }
            }
        }
        for detail in details {
            assert!(detail.starts_with(NOT_READINGS), "{detail}");
            assert!(
                detail.len() <= perfy_wire::broker::DETAIL_LEN
                    && detail.bytes().all(|b| (b' '..=b'~').contains(&b)),
                "{detail}"
            );
        }
    }

    /// Item 292 (D4, BC-08): beside a reading that is not 0, each reading and clock setting of exactly 0 (or -0) is a
    /// field the SDK did not fill: dropped, the rest kept; a sub-zero Tctl is kept as read (DEC-125). Item 301: a
    /// value outside its range beside the 0 refuses the record, where item 292 kept it for the collector to flag.
    #[test]
    fn each_reading_of_exactly_0_is_dropped_and_the_rest_kept() {
        let readings = fields_of(rmsdk::Kind::Reading);
        let both = [readings.clone(), fields_of(rmsdk::Kind::Setting)].concat();
        for kept in readings {
            let judged = judge(zeros_but(kept, 1.25)).expect("kept");
            for field in &both {
                let expected = (*field == kept).then_some(1.25);
                assert_eq!(judged.get(*field), expected, "{kept:?}: {field:?}");
            }
            assert_eq!(judged.get(RmField::PptLimit), Some(200.0), "{kept:?}");
        }
        let with_tctl = |t: f64| {
            record_of(&[
                (RmField::Temperature, t),
                (RmField::PptValue, 45.5),
                (RmField::PeakCoreVoltage, -0.0),
                (RmField::CclkFmax, 5_700.0),
            ])
        };
        for t in [0.0, -0.0] {
            let judged = judge(with_tctl(t)).expect("kept");
            assert_eq!(judged.get(RmField::Temperature), None, "{t}");
            assert_eq!(judged.get(RmField::PeakCoreVoltage), None, "-0 V");
            assert_eq!(judged.get(RmField::CclkFmax), Some(5_700.0));
        }
        for t in [-5.5, 0.125, 47.875, 95.0] {
            let judged = judge(with_tctl(t)).expect("kept");
            #[allow(clippy::cast_possible_truncation)]
            let expected = t as f32;
            assert_eq!(judged.get(RmField::Temperature), Some(expected), "{t}");
        }
        // A value out of every range beside the 0 °C: the record is refused.
        let garbage = judge(record_of(&[
            (RmField::Temperature, 0.0),
            (RmField::PptValue, 3.0e38),
            (RmField::TdcLimit, 3_910.9),
        ]));
        assert!(
            matches!(garbage, Err(Refusal::OutOfRange(rmsdk::Field::PptValue, _))),
            "{garbage:?}"
        );
    }

    /// Item 292 (D4): no value of 0 reaches a sample. The records of 2026-11-08 to 2026-11-10 are skipped, each
    /// reported by a status (review L1); a record with a reading that is not 0 among zeros is sent without its zeros,
    /// after Running.
    #[test]
    fn the_helper_sends_no_reading_of_0() {
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock).at(60.0, Command::Stop);
        let mut sdk = FakeSdk::default();
        let refused = every_record_of_2026_11_08_to_10();
        // The first kind of record had the SDK filled the peak core clock: its zeros go, the other values stay.
        let partly = record_of(&[
            (RmField::Temperature, 0.0),
            (RmField::PptValue, 0.0),
            (RmField::TdcValue, 0.0),
            (RmField::EdcValue, 0.0),
            (RmField::PeakCoreVoltage, 0.0),
            (RmField::PeakSpeed, 4_500.0),
            (RmField::FclkFreq, 0.0),
            (RmField::CclkFmax, 5_700.0),
        ]);
        for record in &refused {
            sdk.reads.push_back(Ok(record.clone()));
            // One after each skipped record: sent without its zeros.
            sdk.reads.push_back(Ok(partly.clone()));
        }
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::OK);
        let samples: Vec<&RmSample> = channel
            .sent
            .iter()
            .filter_map(|(_, r)| match &r.body {
                Body::Sample(s) => Some(s),
                _ => None,
            })
            .collect();
        assert!(
            samples
                .iter()
                .all(|s| s.values.iter().all(|v| *v != Some(0.0))),
            "{samples:?}"
        );
        let partial = samples
            .iter()
            .filter(|s| {
                s.get(RmField::PeakSpeed) == Some(4_500.0)
                    && s.get(RmField::CclkFmax) == Some(5_700.0)
            })
            .count();
        assert_eq!(partial, refused.len());
        let skipped = channel
            .sent
            .iter()
            .filter(
                |(_, r)| matches!(&r.body, Body::Status(s) if s.detail.contains("not readings")),
            )
            .count();
        assert_eq!(skipped, refused.len());
    }

    /// The first kind of record stored 2026-11-08 to 2026-11-10: Tctl 0 °C, PPT 0 W, TDC and EDC 0 A, core voltage
    /// 0 V.
    fn a_record_of_zeros() -> RmSample {
        record_of(&the_records_of_2026_11_08_to_10()[0])
    }

    /// Item 292, review L1: a run of records of zeros longer than MAX_READ_FAILURES (one lasted 1 239 s on
    /// 2026-11-10) is skipped record by record: no sample and no failed read, so the helper keeps running on its one
    /// initialisation and the SDK's `Init` does not run again (outside the PCI mutex, TM-57); each skipped record
    /// sends the "every reading 0" status, so no gap reaches the broker's heartbeat; the first record with readings
    /// after the run follows Running. Before the fix the fifth record of zeros ended the helper (exit FAILED), and each
    /// restart by the supervisor initialised the SDK again.
    #[test]
    fn a_run_of_records_of_zeros_is_skipped_and_the_helper_keeps_running() {
        let zeros = 4 * MAX_READ_FAILURES;
        let clock = FakeClock::new();
        // Reads at 0 s (readings), 1 s to `zeros` s (zeros), then three with readings before the stop.
        let mut channel = FakeChannel::new(&clock).at(f64::from(zeros) + 3.5, Command::Stop);
        let mut sdk = FakeSdk::default();
        sdk.reads.push_back(Ok(a_sample()));
        for _ in 0..zeros {
            sdk.reads.push_back(Ok(a_record_of_zeros()));
        }
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::OK);
        assert_eq!(
            (sdk.init_calls, sdk.shutdowns, sdk.read_calls),
            (1, 1, zeros + 4),
            "one initialisation for every read"
        );
        let skipped = (State::Unavailable, Some(ReasonCode::Transient));
        let mut expected = vec![(State::Starting, None), (State::Running, None)];
        expected.extend(std::iter::repeat_n(skipped, zeros as usize));
        expected.push((State::Running, None));
        assert_eq!(channel.states(), expected);
        let details: Vec<&str> = channel
            .sent
            .iter()
            .filter_map(|(_, r)| match &r.body {
                Body::Status(s) if s.state == State::Unavailable => Some(s.detail.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            details
                .iter()
                .all(|d| *d == "GetCPUParameters: not readings (every reading 0)"),
            "{details:?}"
        );
        assert_eq!(channel.sample_times().len(), 4, "the readings only");
        let heartbeat = crate::broker::supervisor::Timings::PRODUCTION.heartbeat;
        let times: Vec<Duration> = channel.sent.iter().map(|(t, _)| *t).collect();
        let longest = times.windows(2).map(|w| w[1] - w[0]).max().unwrap();
        assert!(longest < heartbeat, "a gap of {longest:?} between records");
    }

    /// Item 292, review L1: records of zeros between failed reads neither count as failed reads nor reset their count,
    /// as a sample skipped on a held PCI mutex does not: four records with limits no CPU has, three records of
    /// zeros, then a fifth record with such limits end the helper at that fifth failed read. Before the fix the first
    /// record of zeros was the fifth failed read.
    #[test]
    fn records_of_zeros_between_failed_reads_neither_count_nor_reset_them() {
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock).at(60.0, Command::Stop);
        let mut sdk = FakeSdk::default();
        for _ in 1..MAX_READ_FAILURES {
            sdk.reads.push_back(Ok(a_record_with_limits_no_cpu_has()));
        }
        for _ in 0..3 {
            sdk.reads.push_back(Ok(a_record_of_zeros()));
        }
        sdk.reads.push_back(Ok(a_record_with_limits_no_cpu_has()));
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::FAILED);
        assert_eq!(sdk.read_calls, MAX_READ_FAILURES + 3);
        assert!(channel.sample_times().is_empty());
    }

    /// Item 292 follow-up review I-2: a run of records of zeros with limits no CPU has (the record of #152, 2026-11-06)
    /// is skipped as any record of zeros is: the helper keeps its one initialisation and sends no sample. Before the
    /// fix each was a failed read, and the fifth ended the helper (its restart initialised the SDK again).
    #[test]
    fn a_run_of_the_records_of_2026_11_06_is_skipped_and_the_helper_keeps_running() {
        let records = 4 * MAX_READ_FAILURES;
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock).at(f64::from(records) + 1.5, Command::Stop);
        let mut sdk = FakeSdk::default();
        for _ in 0..records {
            sdk.reads.push_back(Ok(the_record_of_2026_11_06()));
        }
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::OK);
        assert_eq!(sdk.init_calls, 1);
        let unfilled = channel
            .sent
            .iter()
            .filter(|(_, r)| matches!(&r.body, Body::Status(s) if s.detail == UNFILLED))
            .count();
        assert_eq!(unfilled, usize::try_from(records).unwrap());
        assert_eq!(
            channel.sample_times().len(),
            2,
            "the readings after the run"
        );
    }

    /// Item 292 follow-up review L-3: a run of records of zeros that lasts UNFILLED_LIMIT (its last record read that
    /// long after its first, no sample between them) ends the helper with FAILED after a status that says so, so that
    /// the supervisor's restart initialises the SDK again; a failed read among them neither ends the run nor reaches
    /// MAX_READ_FAILURES. Before the fix such a run was skipped without a bound: the helper sampled on until the stop.
    #[test]
    fn a_run_of_records_of_zeros_ends_the_helper_at_its_limit() {
        let limit = u32::try_from(UNFILLED_LIMIT.as_secs()).unwrap();
        for failed_at in [None, Some(limit / 2)] {
            let clock = FakeClock::new();
            let mut channel = FakeChannel::new(&clock).at(f64::from(limit) + 10.0, Command::Stop);
            let mut sdk = FakeSdk::default();
            // A sample at 0 s, then records of zeros from 1 s to 1 s + UNFILLED_LIMIT.
            sdk.reads.push_back(Ok(a_sample()));
            for i in 0..=limit {
                sdk.reads.push_back(if Some(i) == failed_at {
                    Err(transient(false))
                } else {
                    Ok(a_record_of_zeros())
                });
            }
            assert_eq!(
                run(&mut sdk, &mut channel, &clock, &mut Free),
                exit::FAILED,
                "{failed_at:?}"
            );
            assert_eq!(
                (sdk.init_calls, sdk.read_calls),
                (1, limit + 2),
                "{failed_at:?}"
            );
            let (at, last) = channel.sent.last().unwrap();
            assert_eq!(
                *at,
                UNFILLED_LIMIT + Duration::from_secs(1),
                "{failed_at:?}"
            );
            let Body::Status(end) = &last.body else {
                panic!("{last:?}")
            };
            assert_eq!(
                (end.state, end.reason, end.detail.as_str()),
                (
                    State::Unavailable,
                    Some(ReasonCode::Transient),
                    "GetCPUParameters: not readings (every reading 0 for 1800 s)"
                ),
                "{failed_at:?}"
            );
        }
    }

    /// Item 292 follow-up review L-3: a run of records of zeros one second short of UNFILLED_LIMIT keeps the helper
    /// running on its one initialisation, and a sample starts the count again: two such runs with a sample between
    /// them, then readings until the stop.
    #[test]
    fn runs_of_records_of_zeros_below_the_limit_keep_the_helper_running() {
        let records = u32::try_from(UNFILLED_LIMIT.as_secs()).unwrap();
        let clock = FakeClock::new();
        let mut channel =
            FakeChannel::new(&clock).at(2.0 * f64::from(records) + 4.5, Command::Stop);
        let mut sdk = FakeSdk::default();
        // A sample at 0 s; records of zeros from 1 s to UNFILLED_LIMIT (the last one second short of the limit after the
        // first); a sample; the same run again; a sample, then the FakeSdk's samples.
        sdk.reads.push_back(Ok(a_sample()));
        for _ in 0..2 {
            for _ in 0..records {
                sdk.reads.push_back(Ok(a_record_of_zeros()));
            }
            sdk.reads.push_back(Ok(a_sample()));
        }
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::OK);
        assert_eq!(sdk.init_calls, 1);
        assert_eq!(channel.sample_times().len(), 5, "1 + 1 + 1 + 2 samples");
        assert!(
            channel
                .sent
                .iter()
                .all(|(_, r)| !matches!(&r.body, Body::Status(s) if s.detail == unfilled_end())),
            "no end of a run"
        );
    }

    /// A PCI mutex nobody else holds, whose use number `call` (from 1) takes `asleep` of virtual time: the PC slept
    /// during that read.
    struct SleepsAt<'a> {
        clock: &'a FakeClock,
        call: u32,
        asleep: Duration,
        calls: u32,
    }

    impl PciLock for SleepsAt<'_> {
        fn with_pci<R>(&mut self, f: impl FnOnce() -> R) -> Result<R, String> {
            self.calls += 1;
            if self.calls == self.call {
                self.clock.sleep(self.asleep);
            }
            Ok(f())
        }
    }

    /// Item 292 security review F1 (BC-2680): a run of records of zeros counts awake time only. A sample at 0 s, then
    /// `zeros` records of zeros, with a sleep of two hours during the read of the 999th one; returns the exit code and
    /// the virtual time and detail of the last `Unavailable` status.
    fn a_run_of_zeros_across_a_sleep(zeros: u32) -> (u8, Duration, String) {
        let asleep = Duration::from_secs(2 * 3600);
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock)
            .at(asleep.as_secs_f64() + f64::from(zeros) + 5.0, Command::Stop);
        let mut sdk = FakeSdk::default();
        sdk.reads.push_back(Ok(a_sample()));
        for _ in 0..zeros {
            sdk.reads.push_back(Ok(a_record_of_zeros()));
        }
        let mut lock = SleepsAt {
            clock: &clock,
            call: 1000,
            asleep,
            calls: 0,
        };
        let code = run(&mut sdk, &mut channel, &clock, &mut lock);
        assert_eq!(sdk.init_calls, 1, "one initialisation");
        let (at, last) = channel
            .sent
            .iter()
            .rev()
            .find_map(|(at, r)| match &r.body {
                Body::Status(s) if s.state == State::Unavailable => Some((*at, s.detail.clone())),
                _ => None,
            })
            .unwrap();
        (code, at, last)
    }

    /// Item 292 security review F1: a sleep inside a run of records of zeros does not count toward UNFILLED_LIMIT. With
    /// a sleep of two hours inside it, a run whose awake time stays below the limit keeps the helper running until
    /// the stop. Before the fix the first record of zeros read after the wake ended the helper with FAILED ("every
    /// reading 0 for 1800 s"), before the broker's resume and its settle phase.
    #[test]
    fn a_sleep_inside_a_run_of_records_of_zeros_does_not_count_toward_its_bound() {
        let (code, _, last) = a_run_of_zeros_across_a_sleep(1791);
        assert_eq!(code, exit::OK, "{last}");
        assert_eq!(last, UNFILLED, "the last status: a skipped record");
    }

    /// Item 292 security review F1: the awake time before a sleep still counts, so a run whose awake time reaches
    /// UNFILLED_LIMIT across a sleep ends the helper, UNFILLED_LIMIT of awake time after its first record.
    #[test]
    fn the_awake_time_of_a_run_of_records_of_zeros_ends_it_across_a_sleep() {
        let limit = u32::try_from(UNFILLED_LIMIT.as_secs()).unwrap();
        let (code, at, last) = a_run_of_zeros_across_a_sleep(limit + 10);
        assert_eq!(
            (code, last.as_str()),
            (exit::FAILED, unfilled_end().as_str())
        );
        assert_eq!(
            at,
            Duration::from_secs(1) + UNFILLED_LIMIT + Duration::from_secs(2 * 3600)
        );
    }

    /// Integration security review M1: a field the collector does not store that is outside its range on every record
    /// (a fabric clock of 1e9 MHz, as a CPU that reports it in hertz would give) is dropped and the readings kept: over
    /// two hours of records, one initialisation, one sample a second without that field, and no status after Running.
    /// Before, each record was refused and skipped, and every 30 minutes the helper ended for the supervisor's restart
    /// to initialise the SDK again.
    #[test]
    fn a_field_not_stored_out_of_its_range_on_every_record_keeps_the_readings_for_hours() {
        let records = 2 * 3600u32;
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock).at(f64::from(records) - 0.5, Command::Stop);
        let mut sdk = FakeSdk::default();
        let record = record_of(&[
            (RmField::Temperature, 47.875),
            (RmField::PptValue, 45.5),
            (RmField::FclkFreq, 1.0e9),
        ]);
        for _ in 0..records {
            sdk.reads.push_back(Ok(record.clone()));
        }
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::OK);
        assert_eq!((sdk.init_calls, sdk.read_calls), (1, records));
        assert_eq!(
            channel.states(),
            [(State::Starting, None), (State::Running, None)]
        );
        let samples: Vec<&RmSample> = channel
            .sent
            .iter()
            .filter_map(|(_, r)| match &r.body {
                Body::Sample(s) => Some(s),
                _ => None,
            })
            .collect();
        assert_eq!(samples.len(), usize::try_from(records).unwrap());
        assert!(
            samples.iter().all(|s| s.get(RmField::FclkFreq).is_none()
                && s.get(RmField::Temperature) == Some(47.875)),
            "{:?}",
            samples.first()
        );
    }

    /// Integration security review I1: a stored field is judged as the store keeps it. A Tctl of 0.05 °C beside other
    /// readings is stored as 0 °C (a step of 0.125 °C): it is dropped from the sample, as a Tctl of 0 is, instead of
    /// reaching the store as a 0 °C reading.
    #[test]
    fn a_tctl_the_store_keeps_as_0_is_dropped() {
        let judged = judge(record_of(&[
            (RmField::Temperature, 0.05),
            (RmField::PptValue, 45.5),
        ]))
        .expect("kept");
        assert_eq!(judged.get(RmField::Temperature), None);
        assert_eq!(judged.get(RmField::PptValue), Some(45.5));
    }

    /// Records with a value outside its range, as the store held them on 2026-11-06 and 2026-11-10 (item 301): an
    /// EDC limit of 1.8e6 A and a PPT limit of 7.8e8 W beside readings, a SoC voltage of 2.34 V, a Tctl of 250 °C.
    fn records_out_of_range() -> [RmSample; 4] {
        let readings = [(RmField::Temperature, 47.875), (RmField::PptValue, 45.5)];
        [
            (RmField::EdcLimit, 1.8e6),
            (RmField::PptLimit, 7.8e8),
            (RmField::SocVoltage, 2.34),
            (RmField::Temperature, 250.0),
        ]
        .map(|change| record_of(&[readings.as_slice(), &[change]].concat()))
    }

    /// The details of the `Unavailable` statuses the helper sent, in order.
    fn unavailable_details(channel: &FakeChannel<'_>) -> Vec<String> {
        channel
            .sent
            .iter()
            .filter_map(|(_, r)| match &r.body {
                Body::Status(s) if s.state == State::Unavailable => Some(s.detail.clone()),
                _ => None,
            })
            .collect()
    }

    /// Item 301: a run of records with a limit above its ceiling or a value outside its range, longer than
    /// MAX_READ_FAILURES, is skipped record by record as a run of records of zeros is (review L1): no sample, no failed
    /// read and no restart before UNFILLED_LIMIT, so a false refusal on hardware nobody here owns costs readings and at
    /// most one `Init` of the SDK per UNFILLED_LIMIT (TM-57; integration security review L1); each record's status
    /// names its value, and the first record with readings after the run follows Running. A limit below 1 beside
    /// readings stays a failed read (#152). Before the integration with the record judgement, the helper sent such
    /// records as samples (a high limit dropped, the rest kept).
    #[test]
    fn a_run_of_records_out_of_range_is_skipped_and_the_helper_keeps_running() {
        let records = 4 * MAX_READ_FAILURES;
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock).at(f64::from(records) + 3.5, Command::Stop);
        let mut sdk = FakeSdk::default();
        sdk.reads.push_back(Ok(a_sample()));
        let kinds = records_out_of_range();
        for i in 0..records as usize {
            sdk.reads.push_back(Ok(kinds[i % kinds.len()].clone()));
        }
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::OK);
        assert_eq!(
            (sdk.init_calls, sdk.shutdowns, sdk.read_calls),
            (1, 1, records + 4),
            "one initialisation for every read"
        );
        let skipped = (State::Unavailable, Some(ReasonCode::Transient));
        let mut expected = vec![(State::Starting, None), (State::Running, None)];
        expected.extend(std::iter::repeat_n(skipped, records as usize));
        expected.push((State::Running, None));
        assert_eq!(channel.states(), expected);
        let details = unavailable_details(&channel);
        assert_eq!(
            details[..4],
            [
                "GetCPUParameters: not readings (EDC limit 1.8e6 A too high)",
                "GetCPUParameters: not readings (PPT limit 7.8e8 W too high)",
                "GetCPUParameters: not readings (SoC voltage 2.3 V)",
                "GetCPUParameters: not readings (Tctl 250.0 C)",
            ]
        );
        assert_eq!(channel.sample_times().len(), 4, "the readings only");
    }

    /// Item 301: one run counter for every record that is not readings. A run that mixes records of zeros and records
    /// out of range ends the helper with FAILED when it lasts UNFILLED_LIMIT, measured from its first record whatever
    /// its kind, after a status that names the kind of its last record ("every reading 0 for 1800 s" or "values out
    /// of range for 1800 s"); a limit below 1 beside readings in the run is a failed read, which neither ends the run
    /// nor reaches MAX_READ_FAILURES.
    #[test]
    fn a_run_of_records_of_every_kind_ends_the_helper_at_its_limit() {
        let limit = u32::try_from(UNFILLED_LIMIT.as_secs()).unwrap();
        for last_out_of_range in [true, false] {
            let clock = FakeClock::new();
            let mut channel = FakeChannel::new(&clock).at(f64::from(limit) + 10.0, Command::Stop);
            let mut sdk = FakeSdk::default();
            // A sample at 0 s, then records not readings from 1 s to 1 s + UNFILLED_LIMIT: zeros and records out of
            // range in turn, one record with a limit below 1 among them, the last of the chosen kind.
            sdk.reads.push_back(Ok(a_sample()));
            let out_of_range = records_out_of_range();
            for i in 0..=limit {
                let record = if i == limit {
                    if last_out_of_range {
                        out_of_range[0].clone()
                    } else {
                        a_record_of_zeros()
                    }
                } else if i == limit / 2 {
                    a_record_with_limits_no_cpu_has()
                } else if i % 2 == 0 {
                    a_record_of_zeros()
                } else {
                    out_of_range[i as usize % out_of_range.len()].clone()
                };
                sdk.reads.push_back(Ok(record));
            }
            assert_eq!(
                run(&mut sdk, &mut channel, &clock, &mut Free),
                exit::FAILED,
                "{last_out_of_range}"
            );
            assert_eq!((sdk.init_calls, sdk.read_calls), (1, limit + 2));
            let (at, last) = channel.sent.last().unwrap();
            assert_eq!(*at, UNFILLED_LIMIT + Duration::from_secs(1));
            let Body::Status(end) = &last.body else {
                panic!("{last:?}")
            };
            let expected = if last_out_of_range {
                "GetCPUParameters: not readings (values out of range for 1800 s)"
            } else {
                "GetCPUParameters: not readings (every reading 0 for 1800 s)"
            };
            assert_eq!(
                (end.state, end.reason, end.detail.as_str()),
                (State::Unavailable, Some(ReasonCode::Transient), expected)
            );
        }
    }

    /// Integration security review M1: a run of records refused for one field ends with that record's status (the
    /// field and its value) and then the end of the run, whose code names the field, so that the supervisor tells two
    /// runs that ended on the same field; a run of records of zeros ends with code 0. Every field's code names it.
    #[test]
    fn the_end_of_a_run_names_the_field_of_its_last_record_by_its_code() {
        let limit = u32::try_from(UNFILLED_LIMIT.as_secs()).unwrap();
        let soc = record_of(&[(RmField::Temperature, 47.875), (RmField::SocVoltage, 2.34)]);
        for (record, detail, code, end) in [
            (
                soc,
                "GetCPUParameters: not readings (SoC voltage 2.3 V)",
                11,
                out_of_range_end(),
            ),
            (a_record_of_zeros(), UNFILLED, 0, unfilled_end()),
        ] {
            let clock = FakeClock::new();
            let mut channel = FakeChannel::new(&clock).at(f64::from(limit) + 10.0, Command::Stop);
            let mut sdk = FakeSdk::default();
            sdk.reads.push_back(Ok(a_sample()));
            for _ in 0..=limit {
                sdk.reads.push_back(Ok(record.clone()));
            }
            assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::FAILED);
            let statuses: Vec<(u32, String)> = channel
                .sent
                .iter()
                .filter_map(|(_, r)| match &r.body {
                    Body::Status(s) => Some((s.code, s.detail.clone())),
                    _ => None,
                })
                .collect();
            assert_eq!(
                statuses[statuses.len() - 2..],
                [(0, detail.to_owned()), (code, end.clone())],
                "{end}"
            );
        }
        assert_eq!(refused_field(11), Some(rmsdk::Field::SocVoltage));
        for field in rmsdk::FIELDS {
            for refusal in [
                Refusal::OutOfRange(field, 1.0e9),
                Refusal::HighLimit(field, 1.0e9),
                Refusal::Zero(field),
            ] {
                assert_eq!(refused_field(refusal_code(&refusal)), Some(field));
            }
        }
        assert_eq!(refusal_code(&Refusal::Unfilled), 0);
        assert_eq!(refused_field(0), None);
        assert_eq!(refused_field(17), None);
        assert_eq!(refused_field(u32::MAX), None);
    }

    /// The record of 2026-11-06 that the judgement of version 3 kept (item 304, sensors.md §3.4): a PPT of 4.4 W
    /// beside a Tctl and core and SoC voltages of 0.
    fn a_ppt_beside_zeros() -> RmSample {
        record_of(&[
            (RmField::Temperature, 0.0),
            (RmField::PptValue, 4.4),
            (RmField::PeakCoreVoltage, 0.0),
            (RmField::SocVoltage, 0.0),
        ])
    }

    /// The details of the statuses a run sent with reason `Transient`.
    fn transient_details(channel: &FakeChannel<'_>) -> Vec<String> {
        channel
            .sent
            .iter()
            .filter_map(|(_, r)| match &r.body {
                Body::Status(s) if s.reason == Some(ReasonCode::Transient) => {
                    Some(s.detail.clone())
                }
                _ => None,
            })
            .collect()
    }

    /// A record of readings of a desktop CPU: the six stored readings and the four limits.
    fn a_desktop_record() -> RmSample {
        record_of(&[
            (RmField::Temperature, 47.875),
            (RmField::PptValue, 45.5),
            (RmField::PptLimit, 200.0),
            (RmField::TdcValue, 31.2),
            (RmField::TdcLimit, 160.0),
            (RmField::EdcValue, 52.4),
            (RmField::EdcLimit, 225.0),
            (RmField::HtcLimit, 95.0),
            (RmField::PeakCoreVoltage, 1.244),
            (RmField::SocVoltage, 1.025),
        ])
    }

    /// The records of readings that make the six readings reported (item 304 follow-up review L2): one a second for
    /// the evidence's span, at least its count.
    fn the_evidence() -> u32 {
        rmsdk::REPORT_RECORDS.max(u32::try_from(rmsdk::REPORT_SPAN.as_secs()).unwrap() + 1)
    }

    /// Item 304 (DEC-220): once records of readings gave Tctl a value for long enough (follow-up review L2), a later
    /// record with a Tctl of 0 is not readings: skipped as a record of zeros is (no sample, a `Transient` status naming
    /// the field, neither a failed read nor the end of a run of them: more than MAX_READ_FAILURES of them leave the
    /// helper running), and the next record of readings follows Running. Before the fix the record was sent with the
    /// PPT of 4.4 W, its zeros dropped.
    #[test]
    fn a_reading_of_0_in_a_field_the_cpu_reported_is_skipped_not_sent() {
        let skipped = 2 * MAX_READ_FAILURES;
        let learning = the_evidence();
        let clock = FakeClock::new();
        let mut channel =
            FakeChannel::new(&clock).at(f64::from(learning + skipped) + 1.5, Command::Stop);
        let mut sdk = FakeSdk::default();
        for _ in 0..learning {
            sdk.reads.push_back(Ok(a_desktop_record()));
        }
        for _ in 0..skipped {
            sdk.reads.push_back(Ok(a_ppt_beside_zeros()));
        }
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::OK);
        let samples: Vec<&RmSample> = channel
            .sent
            .iter()
            .filter_map(|(_, r)| match &r.body {
                Body::Sample(s) => Some(s),
                _ => None,
            })
            .collect();
        assert!(
            samples
                .iter()
                .all(|s| s.get(RmField::PptValue) != Some(4.4)),
            "no PPT of 4.4 W: {samples:?}"
        );
        assert_eq!(
            samples.len(),
            learning as usize + 2,
            "the records before and the two after"
        );
        let details = transient_details(&channel);
        assert_eq!(details.len(), skipped as usize, "{details:?}");
        assert!(
            details
                .iter()
                .all(|d| d == "GetCPUParameters: not readings (Tctl 0 C)"),
            "{details:?}"
        );
        assert_eq!(sdk.init_calls, 1, "neither failed reads nor a restart");
        assert_eq!(channel.states().last(), Some(&(State::Running, None)));
    }

    /// Item 304: a reading of 0 in a field no record of readings has given a value (a CPU that does not support it
    /// reads 0 in every record) is dropped and the rest sent, as before.
    #[test]
    fn a_reading_of_0_in_a_field_never_reported_is_dropped() {
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock).at(3.5, Command::Stop);
        let mut sdk = FakeSdk::default();
        for _ in 0..3 {
            sdk.reads.push_back(Ok(a_ppt_beside_zeros()));
        }
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::OK);
        let samples: Vec<RmSample> = channel
            .sent
            .iter()
            .filter_map(|(_, r)| match &r.body {
                Body::Sample(s) => Some(s.clone()),
                _ => None,
            })
            .collect();
        assert!(samples.len() >= 3, "{samples:?}");
        for s in &samples[..3] {
            assert_eq!(s.get(RmField::PptValue), Some(4.4_f32));
            assert_eq!(s.get(RmField::Temperature), None);
            assert_eq!(s.get(RmField::SocVoltage), None);
        }
        assert!(transient_details(&channel).is_empty());
    }

    /// Item 304: a helper started with the fields its CPU reported to the broker's earlier helpers (`--reported`)
    /// refuses a reading of 0 in them from its first record, and the run of such records ends at its bound as a run of
    /// records out of range, its code naming the field, so that the supervisor's hold applies to it.
    #[test]
    fn a_helper_started_with_reported_fields_refuses_a_0_from_its_first_record() {
        let runs = UNFILLED_LIMIT.as_secs() + 2;
        let clock = FakeClock::new();
        // A stop after the bound: a helper that sent the records as samples would stop there, with OK.
        #[allow(clippy::cast_precision_loss)]
        let mut channel = FakeChannel::new(&clock).at(runs as f64 + 10.0, Command::Stop);
        let mut sdk = FakeSdk::default();
        for _ in 0..runs {
            sdk.reads.push_back(Ok(a_ppt_beside_zeros()));
        }
        let tctl = Reported::NONE.with(rmsdk::Field::Temperature);
        assert_eq!(
            super::run(
                &mut sdk,
                &mut channel,
                &clock,
                &mut Free,
                tctl,
                Reported::NONE
            ),
            exit::FAILED
        );
        assert!(channel.sample_times().is_empty());
        let last: Vec<(u32, String)> = channel
            .sent
            .iter()
            .filter_map(|(_, r)| match &r.body {
                Body::Status(s) => Some((s.code, s.detail.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            last[last.len() - 2..],
            [
                (0, "GetCPUParameters: not readings (Tctl 0 C)".to_owned()),
                (1, out_of_range_end())
            ]
        );
        assert_eq!(refused_field(1), Some(rmsdk::Field::Temperature));
    }

    /// The records a run sent as samples.
    fn samples_of(channel: &FakeChannel<'_>) -> Vec<RmSample> {
        channel
            .sent
            .iter()
            .filter_map(|(_, r)| match &r.body {
                Body::Sample(s) => Some(s.clone()),
                _ => None,
            })
            .collect()
    }

    /// Item 304 follow-up review L2: one record of readings no longer makes a field reported. Fewer records of
    /// readings than the evidence needs, or records holding fewer than three readings other than 0 however many (4 413
    /// records of a PPT alone on 2026-11-10), leave a reading of 0 dropped, not refused: the record of a PPT beside zeros
    /// after them is sent without its zeros. Before the follow-up one record made the field reported.
    #[test]
    fn a_field_is_reported_only_after_enough_records_of_readings() {
        let ppt_alone = record_of(&[(RmField::PptValue, 8.0)]);
        let tctl_beside_zeros = record_of(&[
            (RmField::Temperature, 47.875),
            (RmField::PptValue, 0.0),
            (RmField::PeakCoreVoltage, 1.244),
            (RmField::SocVoltage, 1.025),
        ]);
        for (before, count, after) in [
            (a_desktop_record(), 1, a_ppt_beside_zeros()),
            (
                a_desktop_record(),
                rmsdk::REPORT_RECORDS - 1,
                a_ppt_beside_zeros(),
            ),
            (ppt_alone, 4_413, tctl_beside_zeros),
        ] {
            let clock = FakeClock::new();
            let mut channel = FakeChannel::new(&clock).at(f64::from(count) + 3.5, Command::Stop);
            let mut sdk = FakeSdk::default();
            for _ in 0..count {
                sdk.reads.push_back(Ok(before.clone()));
            }
            for _ in 0..3 {
                sdk.reads.push_back(Ok(after.clone()));
            }
            assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::OK);
            assert!(transient_details(&channel).is_empty(), "{count}");
            let samples = samples_of(&channel);
            assert!(
                samples.len() > count as usize + 2,
                "{count}: {}",
                samples.len()
            );
        }
    }

    /// Item 304 follow-up review L3: a reported field whose zeros come and go among records of readings (a CPU that
    /// reads it as 0 at times) is un-learned after UNLEARN_RUNS runs of refused zeros, each right after a record of
    /// readings, within an hour, with more records of readings than such refusals since the first of those runs: the
    /// last of them is skipped, then one Running status (its code naming the field) says that its zeros are dropped
    /// again, and they are from then on. A long run of such records (an SDK failure) counts once and keeps the share of
    /// readings down while it is among the last runs. Before the follow-up every such record was refused for as long as
    /// the broker ran.
    #[test]
    fn a_field_whose_zeros_come_and_go_among_readings_is_un_learned() {
        let learning = the_evidence();
        let runs = u32::try_from(rmsdk::UNLEARN_RUNS).unwrap();
        let tctl_0 = record_of(&[
            (RmField::Temperature, 0.0),
            (RmField::PptValue, 45.5),
            (RmField::PeakCoreVoltage, 1.244),
            (RmField::SocVoltage, 1.025),
        ]);
        let clock = FakeClock::new();
        let total = learning + 1 + 300 + 3 * runs + 3;
        let mut channel = FakeChannel::new(&clock).at(f64::from(total) - 0.5, Command::Stop);
        let mut sdk = FakeSdk::default();
        for _ in 0..learning {
            sdk.reads.push_back(Ok(a_desktop_record()));
        }
        // One run of 300 refused records (an SDK failure), then the zeros among readings: two records of readings,
        // then one with a Tctl of 0.
        sdk.reads.push_back(Ok(a_desktop_record()));
        for _ in 0..300 {
            sdk.reads.push_back(Ok(tctl_0.clone()));
        }
        for _ in 0..runs {
            sdk.reads.push_back(Ok(a_desktop_record()));
            sdk.reads.push_back(Ok(a_desktop_record()));
            sdk.reads.push_back(Ok(tctl_0.clone()));
        }
        for _ in 0..3 {
            sdk.reads.push_back(Ok(tctl_0.clone()));
        }
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::OK);
        let refused = transient_details(&channel)
            .iter()
            .filter(|d| *d == "GetCPUParameters: not readings (Tctl 0 C)")
            .count();
        assert_eq!(
            refused,
            300 + rmsdk::UNLEARN_RUNS,
            "the run of 300, then the ten runs among readings"
        );
        let line = unlearned_detail(rmsdk::Field::Temperature);
        assert_eq!(line, "Tctl of 0 dropped again: 10 runs of 0 in 1 h");
        let lines: Vec<(State, u32)> = channel
            .sent
            .iter()
            .filter_map(|(_, r)| match &r.body {
                Body::Status(s) if s.detail == line => Some((s.state, s.code)),
                _ => None,
            })
            .collect();
        assert_eq!(lines, [(State::Running, 1)]);
        let tail: Vec<RmSample> = samples_of(&channel).into_iter().rev().take(3).collect();
        assert!(
            tail.iter()
                .all(|s| s.get(RmField::Temperature).is_none()
                    && s.get(RmField::PptValue) == Some(45.5)),
            "its zeros dropped again: {tail:?}"
        );
        for field in rmsdk::FIELDS {
            let line = unlearned_detail(field);
            assert!(
                line.len() <= perfy_wire::broker::DETAIL_LEN && line.is_ascii(),
                "{line}"
            );
        }
    }

    /// Item 305 (DEC-221): a record of readings with a single limit below 0 other than the PPT limit is not readings:
    /// skipped (no sample, a `Transient` status naming the limit with `below 0`, neither a failed read nor the end of
    /// a run of them), and a run of such records ends at its bound as a run of records out of range, its code naming
    /// the limit. Before the fix the limit was dropped and the readings sent.
    #[test]
    fn a_single_limit_below_0_is_skipped_not_sent_nor_a_failed_read() {
        let negative = record_of(&[
            (RmField::Temperature, 47.875),
            (RmField::PptValue, 45.5),
            (RmField::TdcLimit, -2.0),
        ]);
        let runs = UNFILLED_LIMIT.as_secs() + 2;
        let clock = FakeClock::new();
        #[allow(clippy::cast_precision_loss)]
        let mut channel = FakeChannel::new(&clock).at(runs as f64 + 10.0, Command::Stop);
        let mut sdk = FakeSdk::default();
        for _ in 0..runs {
            sdk.reads.push_back(Ok(negative.clone()));
        }
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::FAILED);
        assert!(channel.sample_times().is_empty());
        assert_eq!(sdk.init_calls, 1, "neither failed reads nor a restart");
        let statuses: Vec<(u32, String)> = channel
            .sent
            .iter()
            .filter_map(|(_, r)| match &r.body {
                Body::Status(s) if s.reason == Some(ReasonCode::Transient) => {
                    Some((s.code, s.detail.clone()))
                }
                _ => None,
            })
            .collect();
        let record = "GetCPUParameters: not readings (TDC limit -2.0 A below 0)";
        assert!(
            statuses[..statuses.len() - 1]
                .iter()
                .all(|(code, d)| *code == 0 && d == record),
            "{statuses:?}"
        );
        assert_eq!(statuses.last(), Some(&(5, out_of_range_end())));
        assert_eq!(refused_field(5), Some(rmsdk::Field::TdcLimit));
    }

    #[test]
    fn the_helper_exits_when_the_broker_goes_away() {
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock).closed_at(3.5);
        let mut sdk = FakeSdk::default();
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::OK);
        assert_eq!(sdk.shutdowns, 1);
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock);
        channel.broken_after = Some(3);
        let mut sdk = FakeSdk::default();
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::OK);
        assert_eq!(channel.sent.len(), 3);
    }

    #[test]
    fn a_malformed_command_stops_the_helper() {
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock);
        channel
            .commands
            .push_back((Duration::from_secs(1), Ok([0u8; COMMAND_LEN])));
        let mut sdk = FakeSdk::default();
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::FAILED);
    }

    /// The SDK's bin folder, and (item 304) the fields the CPU reported to the broker's earlier helpers and those it
    /// un-learned: decimal bits of stored readings only, no field in both.
    #[test]
    fn helper_arguments_name_the_sdk_bin_folder_and_the_reported_fields_only() {
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let parsed = |dir: &str, reported: Reported, unlearned: Reported| Args {
            sdk_dir: dir.to_owned(),
            reported,
            unlearned,
        };
        assert_eq!(
            parse_args(&args(&["rmsdk", "--sdk-dir", r"C:\SDK\bin"])).unwrap(),
            parsed(r"C:\SDK\bin", Reported::NONE, Reported::NONE)
        );
        let six = rmsdk::FIELDS
            .into_iter()
            .fold(Reported::NONE, Reported::with);
        let bits = six.bits().to_string();
        assert_eq!(
            parse_args(&args(&[
                "rmsdk",
                "--sdk-dir",
                r"C:\SDK\bin",
                REPORTED_FLAG,
                &bits
            ]))
            .unwrap(),
            parsed(r"C:\SDK\bin", six, Reported::NONE)
        );
        let soc = Reported::NONE.with(rmsdk::Field::SocVoltage);
        assert_eq!(
            parse_args(&args(&[
                "rmsdk",
                "--sdk-dir",
                r"C:\SDK\bin",
                REPORTED_FLAG,
                &six.minus(soc).bits().to_string(),
                UNLEARNED_FLAG,
                &soc.bits().to_string(),
            ]))
            .unwrap(),
            parsed(r"C:\SDK\bin", six.minus(soc), soc)
        );
        assert_eq!(
            parse_args(&args(&[
                "rmsdk",
                "--sdk-dir",
                r"C:\SDK\bin",
                "--reported",
                "0"
            ]))
            .unwrap()
            .reported,
            Reported::NONE
        );
        // The PPT limit's bit (position 2) names no reading; 65 536 is no u16.
        for bad in [
            args(&["rmsdk"]),
            args(&["pawnio", "--sdk-dir", r"C:\SDK\bin"]),
            args(&["rmsdk", "--sdk-dir", r"C:\SDK"]),
            args(&["rmsdk", "--sdk-dir", r"C:\SDK\bin", "--x"]),
            args(&["rmsdk", "--sdk-dir", r"C:\SDK\bin", "--reported"]),
            args(&["rmsdk", "--sdk-dir", r"C:\SDK\bin", "--reported", "4"]),
            args(&["rmsdk", "--sdk-dir", r"C:\SDK\bin", "--reported", "65536"]),
            args(&["rmsdk", "--sdk-dir", r"C:\SDK\bin", "--reported", "-1"]),
            args(&["rmsdk", "--sdk-dir", r"C:\SDK\bin", "--reported", "+1"]),
            args(&["rmsdk", "--sdk-dir", r"C:\SDK\bin", "--reported", ""]),
            args(&["rmsdk", "--sdk-dir", r"C:\SDK\bin", "--reported", "0x3"]),
            args(&["rmsdk", "--sdk-dir", r"C:\SDK\bin", "--reported", "1", "2"]),
            args(&["rmsdk", "--sdk-dir", r"C:\SDK\bin", "--x", "1"]),
            // Un-learned without reported, in the other order, a field in both, an unknown bit.
            args(&["rmsdk", "--sdk-dir", r"C:\SDK\bin", "--unlearned", "1"]),
            args(&[
                "rmsdk",
                "--sdk-dir",
                r"C:\SDK\bin",
                "--unlearned",
                "1",
                "--reported",
                "2",
            ]),
            args(&[
                "rmsdk",
                "--sdk-dir",
                r"C:\SDK\bin",
                "--reported",
                "3",
                "--unlearned",
                "1",
            ]),
            args(&[
                "rmsdk",
                "--sdk-dir",
                r"C:\SDK\bin",
                "--reported",
                "3",
                "--unlearned",
                "4",
            ]),
            args(&[
                "rmsdk",
                "--sdk-dir",
                r"C:\SDK\bin",
                "--reported",
                "3",
                "--unlearned",
            ]),
        ] {
            assert!(parse_args(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn loader_refusals_map_to_their_reason_codes() {
        use perfy_win::vendor::Refusal;
        assert_eq!(
            refusal_reason(&Refusal::HashMismatch { actual: [0; 32] }),
            ReasonCode::HashNotAllowListed
        );
        assert_eq!(
            refusal_reason(&Refusal::ForeignModule { path: "x".into() }),
            ReasonCode::UnsafeDirectoryAcl
        );
        assert_eq!(
            refusal_reason(&Refusal::RuntimeMissing {
                name: "msvcp140.dll"
            }),
            ReasonCode::VendorRuntimeMissing
        );
        assert_eq!(
            refusal_reason(&Refusal::SignerMismatch { actual: "x".into() }),
            ReasonCode::SignatureInvalid
        );
    }

    /// The shim record maps field by field to the wire sample, -1 to absent.
    #[test]
    fn shim_records_map_to_samples() {
        let mut r = crate::rmsdk::CpuRecord::zeroed();
        r.temperature = 61.5;
        r.ppt_value = 88.5;
        r.ppt_limit = 200.0;
        r.tdc_value_vdd = -1.0;
        r.chtc_limit = 95.0;
        r.peak_core_voltage = 1.35;
        r.cclk_fmax = 5750.0;
        r.cores_reported = 16;
        let s = RmSample::from_raw(r.cores_reported, &raw_values(&r));
        assert_eq!(s.get(RmField::Temperature), Some(61.5));
        assert_eq!(s.get(RmField::PptValue), Some(88.5));
        assert_eq!(s.get(RmField::TdcValue), None);
        assert_eq!(s.get(RmField::HtcLimit), Some(95.0));
        assert_eq!(s.get(RmField::CclkFmax), Some(5750.0));
        assert_eq!(s.cores, 16);
    }

    /// The real shim on the first-party fake SDK (`shim/rm_fake.cpp`, linked only into this test binary):
    /// Running, samples with the fake's values, a resume, and the stop. No AMD file is loaded.
    #[cfg(feature = "rmsdk")]
    #[test]
    fn the_loop_drives_the_real_shim_on_the_fake_sdk() {
        const NAME: &str =
            "broker::rmsdk_helper::tests::the_loop_drives_the_real_shim_on_the_fake_sdk";
        if !crate::rmsdk::fresh::is_child(NAME) {
            return crate::rmsdk::fresh::run(NAME);
        }
        #[link(name = "perfy_rm_fake", kind = "static")]
        unsafe extern "C" {
            fn perfy_rm_fake_get_platform();
            safe fn perfy_rm_fake_set_mode(mode: i32);
            safe fn perfy_rm_fake_inits() -> i32;
        }
        perfy_rm_fake_set_mode(0);
        let fake =
            std::ptr::NonNull::new(perfy_rm_fake_get_platform as *mut std::ffi::c_void).unwrap();
        // SAFETY: `fake` is the fake's GetPlatform (IPlatform& (void)), linked into this test binary.
        let mut sdk = unsafe { ShimSdk::new(fake) };
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock)
            .at(1.5, Command::Resume)
            .at(3.5, Command::Stop);
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::OK);
        assert_eq!(perfy_rm_fake_inits(), 2);
        let sample = channel
            .sent
            .iter()
            .find_map(|(_, r)| match &r.body {
                Body::Sample(s) => Some(s.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(sample.get(RmField::Temperature), Some(61.5));
        assert_eq!(sample.get(RmField::PptLimit), Some(200.0));
        assert_eq!(sample.get(RmField::TdcValue), Some(40.25));
        assert_eq!(sample.cores, 4);
        // GetCPUParameters raises an access violation: the shim is poisoned and the helper stops.
        perfy_rm_fake_set_mode(0);
        let clock = FakeClock::new();
        let mut channel = FakeChannel::new(&clock).at(30.0, Command::Stop);
        // SAFETY: as above.
        let mut sdk = unsafe { ShimSdk::new(fake) };
        perfy_rm_fake_set_mode(6);
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut Free), exit::FAILED);
        assert_eq!(
            channel.states().last(),
            Some(&(State::Unavailable, Some(ReasonCode::Transient)))
        );
    }
}
