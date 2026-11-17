//! The production Ryzen Master helper, `perfy-broker --helper rmsdk --sdk-dir <bin folder>` (M4b,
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
//!    status with reason `Contended` and the skipped count at the first skip and then once per [`MIN_PERIOD`],
//!    and `Running` at the next sample, CR-R11-F01/F02), and sends each sample as a fixed-layout record (a record
//!    of zeros is skipped too, with a `Transient` status per record, item 292: [`judge`]; a run of them that lasts
//!    [`UNFILLED_LIMIT`] ends the helper, follow-up review L-3); the
//!    samples and statuses are the broker's heartbeat; audits the modules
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
/// The longest run of records of zeros the helper skips (item 292 follow-up review L-3): from the first record of the
/// run to the current one, without a sample between them. Longer than the longest run seen, 1 239 s on 2026-11-10,
/// which ended without a restart. At this bound the helper sends a status that says so ([`unfilled_end`]) and ends
/// with `FAILED`, and the supervisor's restart initialises the SDK again: a state that only a new `Init` clears, or
/// one that lasts, costs at most one `Init` per bound (TM-57).
pub const UNFILLED_LIMIT: Duration = Duration::from_secs(1800);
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

/// The loop after the SDK is loaded (steps 6 to 8 of the module documentation). Returns the exit code.
pub fn run<S: Sdk, C: Channel, K: Clock, L: PciLock>(
    sdk: &mut S,
    channel: &mut C,
    clock: &K,
    lock: &mut L,
) -> u8 {
    let mut out = Out {
        channel,
        clock,
        seq: 0,
    };
    let code = match sample_loop(sdk, &mut out, lock) {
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
) -> Result<u8, String> {
    if !start(sdk, out)? {
        return Ok(exit::FAILED);
    }
    let mut next_read = out.clock.now();
    let mut next_audit = out.clock.now() + AUDIT_EVERY;
    let mut failures = 0u32;
    // CR-R11-F01: samples skipped on a held PCI mutex, in total and in the current run of skips; the next
    // `Contended` status of that run.
    let mut skipped = 0u64;
    let mut contended = false;
    let mut next_contended_status = out.clock.now();
    // Item 292 (review L1): when the current run of records of zeros began, at the first one skipped since the last
    // sample or initialisation (failed reads and samples skipped on a held PCI mutex do not end the run); bounded by
    // UNFILLED_LIMIT (follow-up review L-3).
    let mut unfilled_since: Option<Instant> = None;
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
        let read = match lock.with_pci(|| sdk.read()) {
            Ok(Ok(record)) => match judge(record) {
                Ok(sample) => Ok(sample),
                // #152 (BC-2909): a record the SDK returns as a success with limits no CPU has beside readings is a
                // failed read, never a sample (beside readings of 0 it is skipped below, follow-up review I-2).
                Err(Refusal::Implausible(detail)) => Err(ReadError {
                    fatal: false,
                    code: 0,
                    detail,
                }),
                // Item 292 (review L1): a record of zeros is skipped as a sample on a held PCI mutex is: no sample,
                // and neither a failed read nor a read that ends a run of them. The SDK fills its record again on
                // its own (runs of up to 21 minutes, 2026-11-08 to 2026-11-10); ending the helper would run the
                // SDK's `Init` again, outside the PCI mutex (TM-57), at every restart. One status per skipped
                // record, at most one a second (the reads' period), keeps the broker's heartbeat. Follow-up review
                // L-3: a run that lasts UNFILLED_LIMIT ends the helper, so that the supervisor's restart initialises
                // the SDK again.
                Err(refusal @ Refusal::Unfilled) => {
                    let since = *unfilled_since.get_or_insert(now);
                    if now.saturating_duration_since(since) >= UNFILLED_LIMIT {
                        out.status(
                            State::Unavailable,
                            Some(ReasonCode::Transient),
                            0,
                            &unfilled_end(),
                        )?;
                        return Ok(exit::FAILED);
                    }
                    out.status(
                        State::Unavailable,
                        Some(ReasonCode::Transient),
                        0,
                        refusal.detail(),
                    )?;
                    continue;
                }
            },
            Ok(Err(e)) => Err(e),
            Err(why) => {
                // Another tool held the PCI mutex: no SDK call was made; the sample is skipped. The status keeps
                // the broker's heartbeat (3 s) satisfied while the hold lasts, so a long hold is shown as
                // `Contended` instead of a hung helper and a crash loop (CR-R11-F01).
                skipped = skipped.saturating_add(1);
                if !contended || now >= next_contended_status {
                    out.status(
                        State::Unavailable,
                        Some(ReasonCode::Contended),
                        0,
                        &contended_detail(&why, skipped),
                    )?;
                    next_contended_status = now + MIN_PERIOD;
                }
                contended = true;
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

/// The least value of a limit the SDK reports (W, A, °C): no CPU has a PPT, TDC, EDC or HTC limit below it (a
/// handheld's PPT limit is several watts).
pub const MIN_LIMIT: f32 = 1.0;

/// The highest power limit a record keeps, W (item 292 review L3): no desktop or laptop CPU package draws 3 000 W,
/// more than a desktop power supply delivers. The bound of the store's power range (`P_POWER`, DEC-125).
pub const MAX_LIMIT_W: f32 = 3_000.0;
/// The highest current limit a record keeps, A: 3 000 A is 3 000 W at a core voltage of 1 V. The bound of the
/// store's current range (`P_CURRENT`).
pub const MAX_LIMIT_A: f32 = 3_000.0;
/// The highest temperature limit a record keeps, °C: silicon shuts down far below 200 °C (a CPU throttles at its
/// highest junction temperature, about 100 °C). The bound of the store's temperature range (`P_TEMP`).
pub const MAX_LIMIT_C: f32 = 200.0;

/// The limits judged, with their names and units (ASCII: the wire's status detail is printable ASCII) and the
/// highest value a record keeps.
const LIMITS: [(RmField, &str, &str, f32); 4] = [
    (RmField::PptLimit, "PPT limit", "W", MAX_LIMIT_W),
    (RmField::TdcLimit, "TDC limit", "A", MAX_LIMIT_A),
    (RmField::EdcLimit, "EDC limit", "A", MAX_LIMIT_A),
    (RmField::HtcLimit, "HTC limit", "C", MAX_LIMIT_C),
];

/// The readings of a record: what the SDK measures, neither a limit nor a clock setting.
const READINGS: [RmField; 10] = [
    RmField::Temperature,
    RmField::PptValue,
    RmField::TdcValue,
    RmField::EdcValue,
    RmField::PeakCoreVoltage,
    RmField::AvgCoreVoltage,
    RmField::SocVoltage,
    RmField::PeakSpeed,
    RmField::VddPower,
    RmField::SocPower,
];

/// The clock settings of a record: the fabric clock at P0 and the highest core clock. They are not readings, so a
/// record of zeros with them filled is still not readings.
const CLOCK_SETTINGS: [RmField; 2] = [RmField::FclkFreq, RmField::CclkFmax];

/// The start of the detail of every [`Refusal`]. After a verified start, the staged install and re-enable steps
/// record instead of failing a newest state event that starts with "rmsdk: Unavailable (Transient): " and this
/// prefix: a read failure caused outside the installation (`Test-PerfyEvidenceOutside` in
/// `scripts/admin/PerfyAdmin.psm1`, HELPER-OUTSIDE, BC-2911; item 292 review I1), or records of zeros ([`ZEROS`]).
pub const NOT_READINGS: &str = "GetCPUParameters: not readings (";

/// The status detail of a skipped record of zeros ([`Refusal::Unfilled`]).
pub const UNFILLED: &str = "GetCPUParameters: not readings (every reading 0)";

/// The start of the details of the records of zeros: [`UNFILLED`] and [`unfilled_end`]. After a verified start, the
/// staged steps wait for a newest state that starts with "rmsdk: Unavailable (Transient): " and this text (at most
/// 5 s more, as for `Contended`), then record it with the note that no reading is proven, since the cause of the
/// records of zeros is not established (`Test-PerfyEvidenceUnfilled`, item 292 follow-up review L-2).
pub const ZEROS: &str = "GetCPUParameters: not readings (every reading 0";

/// The status detail of a run of records of zeros that reached [`UNFILLED_LIMIT`], before the helper ends (item 292
/// follow-up review L-3): "GetCPUParameters: not readings (every reading 0 for 1800 s)".
pub fn unfilled_end() -> String {
    format!("{ZEROS} for {} s)", UNFILLED_LIMIT.as_secs())
}

/// Why [`judge`] refused a record. Each detail starts with [`NOT_READINGS`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Values no CPU has (#152): a failed read; the detail names the first one.
    Implausible(String),
    /// Every reading present is 0 (item 292): the SDK did not fill its record. Skipped, not a failed read (review
    /// L1).
    Unfilled,
}

impl Refusal {
    /// The status detail.
    pub fn detail(&self) -> &str {
        match self {
            Refusal::Implausible(detail) => detail,
            Refusal::Unfilled => UNFILLED,
        }
    }
}

/// Judges a record (#152, BC-2909). First the limits it reports (absent ones are not judged) above the ceiling of
/// their unit ([`MAX_LIMIT_W`], [`MAX_LIMIT_A`], [`MAX_LIMIT_C`]): each is dropped, and the record judged without it
/// (item 292 review L3: the SDK failure of item 292 stored a TDC limit of 3 910.9 A, an EDC limit of 9.8e8 A and a
/// PPT limit of 7.8e8 W). A high limit is never a reason to refuse the record, as a low one is: a limit set to
/// "unlimited" reads high too (PBO limits set to "Motherboard" are reported to read 1 000 W, *unverified here*,
/// sensors.md §3.4), and the same setting
/// raises the PPT, TDC and EDC limits together, so neither a high PPT limit nor several high limits mark a record
/// that is not readings, and refusing would turn such a setting into failed reads and helper restarts. Values as far
/// above any setting as 9.8e8 A mark a record the SDK filled wrongly; they were seen only beside readings of 0, which
/// are skipped below. Beside readings that are not 0, those readings are kept, and the collector flags the ones out
/// of their ranges (DEC-125); the dropped limit reads as absent, as a limit the CPU does not report (item 292
/// follow-up review I-3: a second bound that would skip such a record was not added, since none was seen).
///
/// Then its zeros (item 292, D4, BC-08): the shim zeroes the SDK's `CPUParameters` before each call, so a field the
/// SDK did not fill reads exactly 0, and no reading or clock setting of a running CPU is exactly 0 (a Tctl of
/// 0.000 °C needs sub-zero cooling). A record whose every reading present ([`READINGS`]) is 0 is not readings,
/// whatever its limits, low ones included, and clock settings: [`Refusal::Unfilled`], which the helper skips (stored
/// 2026-11-08 to 2026-11-10 in runs of up to 21 minutes: Tctl 0 °C, PPT 0 W, TDC and EDC 0 A and core voltage 0 V,
/// some beside a TDC limit of 3 910.9 A or an EDC limit of 9.8e8 A; the CPU temperature chart fell to 0 °C). The
/// record of #152 is one (2026-11-06, after AMD Software's own SDK client had run: success with a PPT limit of
/// 0.2 W, an EDC limit of 193.3 A, TDC and HTC limits of 0 and every value 0): it is judged by its zeros before its
/// low limits, so that every record of zeros is skipped alike and none restarts the helper (item 292 follow-up
/// review I-2; it was a failed read, and five in a row initialised the SDK again outside the PCI mutex, TM-57,
/// although whether that state needs a new `Init` was never established, and the bound of a run of zeros,
/// [`UNFILLED_LIMIT`], gives one).
///
/// Then the limits below [`MIN_LIMIT`]. A PPT limit below it, or two or more such limits, beside a reading that is
/// not 0 (or no reading at all), make the record values that are not readings: [`Refusal::Implausible`] with the
/// first one named, a failed read. A single other limit below it is dropped and the record kept (review M1: a CPU
/// might report a limit it does not have as 0 rather than -1, and must keep its other readings). In any other
/// record, each reading and clock setting of exactly 0 is dropped and the rest kept; any other value, a sub-zero
/// Tctl included, is kept as read (DEC-125).
pub fn judge(mut sample: RmSample) -> Result<RmSample, Refusal> {
    for (field, _, _, max) in LIMITS {
        if let Some(slot) = RmField::ALL
            .iter()
            .position(|f| *f == field)
            .and_then(|at| sample.values.get_mut(at))
            && slot.is_some_and(|v| v > max)
        {
            *slot = None;
        }
    }
    let mut readings = READINGS.iter().filter_map(|f| sample.get(*f)).peekable();
    if readings.peek().is_some() && readings.all(|v| v == 0.0) {
        return Err(Refusal::Unfilled);
    }
    let bad: Vec<(usize, &str, &str, f32)> = LIMITS
        .iter()
        .filter_map(|(field, name, unit, _)| {
            let at = RmField::ALL.iter().position(|f| f == field)?;
            sample
                .get(*field)
                .filter(|v| *v < MIN_LIMIT)
                .map(|v| (at, *name, *unit, v))
        })
        .collect();
    let ppt = bad.iter().any(|(_, name, _, _)| *name == "PPT limit");
    match bad.first() {
        None => {}
        Some((_, name, unit, v)) if ppt || bad.len() > 1 => {
            // Scientific notation for a huge value, so that the detail keeps within the wire's 64 characters.
            let shown = if v.abs() < 1.0e4 {
                format!("{v:.1}")
            } else {
                format!("{v:.1e}")
            };
            return Err(Refusal::Implausible(format!(
                "{NOT_READINGS}{name} {shown} {unit})"
            )));
        }
        Some((at, _, _, _)) => {
            if let Some(slot) = sample.values.get_mut(*at) {
                *slot = None;
            }
        }
    }
    for (slot, field) in sample.values.iter_mut().zip(RmField::ALL) {
        if *slot == Some(0.0) && (READINGS.contains(&field) || CLOCK_SETTINGS.contains(&field)) {
            *slot = None;
        }
    }
    Ok(sample)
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

/// Parses `rmsdk --sdk-dir <dir>` (the arguments after `--helper`).
pub fn parse_args(args: &[String]) -> Result<String, String> {
    match args {
        [kind, flag, dir] if kind == "rmsdk" && flag == "--sdk-dir" => {
            super::settings::check_sdk_dir(dir)?;
            Ok(dir.clone())
        }
        _ => Err("usage: perfy-broker --helper rmsdk --sdk-dir <the SDK's bin folder>".to_owned()),
    }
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
    let sdk_dir = match parse_args(args) {
        Ok(d) => d,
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
    let mut sdk = match load(&sdk_dir, &install_dir) {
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
    run(&mut sdk, &mut channel, &clock, &mut pci)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;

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
        let mut channel = FakeChannel::new(&clock).at(1.1, Command::Stop);
        let mut sdk = FakeSdk::default();
        let mut pci = PciMutex::injected(&name);
        assert_eq!(run(&mut sdk, &mut channel, &clock, &mut pci), exit::OK);
        assert_eq!(sdk.read_calls, 0);
        assert!(channel.sample_times().is_empty());
        // CR-R11-F01: Contended at the first skip and again a period later (attempts at 0, 0.25, 0.5, 0.75 and
        // 1.0 s, virtual time).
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
        assert!(detail.starts_with("5 skipped, "), "{detail}");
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
    /// out at the first skip and then once per period, no gap between records reaches the heartbeat, and the
    /// first sample after the hold is announced by `Running`.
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
            (vec![(RmField::PptLimit, 0.99)], true),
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
                assert!(matches!(refusal, Refusal::Implausible(_)), "{refusal:?}");
                let detail = refusal.detail();
                assert!(detail.len() <= 64 && detail.is_ascii(), "{detail}");
                assert!(detail.ends_with(')'), "{detail}");
            }
        }
        // One other limit below 1: dropped, the rest kept.
        let kept = judge(with(&[
            (RmField::HtcLimit, 0.0),
            (RmField::PptLimit, 200.0),
        ]))
        .expect("kept");
        assert_eq!(kept.get(RmField::HtcLimit), None);
        assert_eq!(kept.get(RmField::PptLimit), Some(200.0));
        assert_eq!(kept.get(RmField::Temperature), Some(60.0));
    }

    /// A record of the given fields, the others absent (-1).
    fn record_of(pairs: &[(RmField, f64)]) -> RmSample {
        let mut raw = [-1.0; RmField::COUNT];
        for (field, value) in pairs {
            raw[at(*field)] = *value;
        }
        RmSample::from_raw(16, &raw)
    }

    /// Item 292 review L3: a limit above the ceiling of its unit is no limit of a desktop or laptop CPU: it is
    /// dropped and the readings beside it are kept. The limits the SDK failure of item 292 stored (a TDC limit of
    /// 3 910.9 A, an EDC limit of 9.8e8 A, a PPT limit of 7.8e8 W), and an HTC limit of 250 °C, each beside readings
    /// that are not 0, alone and all together. Before the fix the judge kept each of them.
    #[test]
    fn a_limit_above_the_ceiling_of_its_unit_is_dropped_and_the_readings_kept() {
        let observed = [
            (RmField::TdcLimit, 3_910.9),
            (RmField::EdcLimit, 983_112_450.0),
            (RmField::PptLimit, 7.8e8),
            (RmField::HtcLimit, 250.0),
        ];
        let readings = [(RmField::Temperature, 47.875), (RmField::PptValue, 45.5)];
        let records = observed
            .iter()
            .map(|limit| vec![*limit])
            .chain([observed.to_vec()]);
        for limits in records {
            let judged = judge(record_of(
                &[readings.as_slice(), limits.as_slice()].concat(),
            ))
            .expect("kept");
            for (field, _) in &limits {
                assert_eq!(judged.get(*field), None, "{field:?} in {limits:?}");
            }
            for (field, value) in readings {
                assert_eq!(
                    judged.get(field).map(f64::from),
                    Some(value),
                    "{field:?} beside {limits:?}"
                );
            }
        }
    }

    /// Item 292 review L3: every limit up to the ceiling of its unit is kept: a limit at its ceiling, the values
    /// reported for PBO limits set to "Motherboard" (PPT 1 000 W, TDC and EDC 540 A; unverified here), and a desktop
    /// CPU's own limits.
    #[test]
    fn limits_up_to_the_ceiling_of_their_unit_are_kept() {
        for (field, value) in [
            (RmField::PptLimit, f64::from(MAX_LIMIT_W)),
            (RmField::TdcLimit, f64::from(MAX_LIMIT_A)),
            (RmField::EdcLimit, f64::from(MAX_LIMIT_A)),
            (RmField::HtcLimit, f64::from(MAX_LIMIT_C)),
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

    /// Item 292 review L3: the ceiling of each limit is the bound the store applies to the readings of its unit
    /// (DEC-125): the PPT limit's is that of the PPT, the TDC and EDC limits' that of their currents, the HTC
    /// limit's that of Tctl.
    #[test]
    fn the_ceiling_of_each_limit_is_the_stores_bound_for_its_reading() {
        for (limit, reading) in [
            (RmField::PptLimit, "cpu.ppt"),
            (RmField::TdcLimit, "cpu.tdc"),
            (RmField::EdcLimit, "cpu.edc"),
            (RmField::HtcLimit, "cpu.tctl"),
        ] {
            let ceiling = LIMITS
                .iter()
                .find(|(field, ..)| *field == limit)
                .map(|(.., max)| f64::from(*max));
            let bound = perfy_model::metrics::plausible_range(reading).map(|range| range.max);
            assert!(ceiling.is_some(), "{limit:?} is judged");
            assert_eq!(ceiling, bound, "{limit:?} against {reading}");
        }
    }

    /// Item 292 review I2: every field of a record is exactly one of a limit ([`LIMITS`]), a reading ([`READINGS`])
    /// and a clock setting ([`CLOCK_SETTINGS`]), so the judge sees every field, under one rule. The tests of the
    /// judge use these lists.
    #[test]
    fn every_field_is_one_of_a_limit_a_reading_and_a_clock_setting() {
        for field in RmField::ALL {
            let classes = [
                LIMITS.iter().filter(|(f, ..)| *f == field).count(),
                READINGS.iter().filter(|f| **f == field).count(),
                CLOCK_SETTINGS.iter().filter(|f| **f == field).count(),
            ];
            assert_eq!(classes.iter().sum::<usize>(), 1, "{field:?}: {classes:?}");
        }
    }

    /// Item 292 follow-up review I-5: which fields are clock settings is fixed here, as sensors.md §3.4 documents
    /// (`fFCLKP0Freq`, `fCCLK_Fmax`), and not taken from the production list: the tests of the judge take their
    /// expectations from [`READINGS`] and [`CLOCK_SETTINGS`], so moving a reading into the clock settings would change
    /// which records are skipped without failing them. The four limits are fixed by
    /// `the_ceiling_of_each_limit_is_the_stores_bound_for_its_reading`, so with
    /// `every_field_is_one_of_a_limit_a_reading_and_a_clock_setting` the readings are every other field.
    #[test]
    fn the_clock_settings_are_the_fabric_clock_and_the_highest_core_clock() {
        assert_eq!(
            CLOCK_SETTINGS.as_slice(),
            [RmField::FclkFreq, RmField::CclkFmax].as_slice()
        );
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
        for f in READINGS.iter().chain(&CLOCK_SETTINGS) {
            raw[at(*f)] = 0.0;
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
        records.extend(CLOCK_SETTINGS.map(|f| zeros_but(f, 2_000.0)));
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
        let detail = Refusal::Unfilled.detail();
        assert!(detail.contains("not readings"), "{detail}");
        assert!(detail.len() <= 64 && detail.is_ascii(), "{detail}");
        // A record without any reading present (every field -1) is not judged by its readings (#152).
        let none = RmSample::from_raw(4, &[-1.0; RmField::COUNT]);
        assert_eq!(judge(none.clone()), Ok(none));
    }

    /// Item 292 review I1: the detail of every refusal starts with [`NOT_READINGS`]: limits no CPU has (#152: a low
    /// PPT limit, a huge negative one, two low limits, the limits of the record of 2026-11-06 beside a reading) and
    /// every record of zeros (the record of 2026-11-06 itself and those of 2026-11-08 to 2026-11-10).
    #[test]
    fn every_refusal_detail_starts_with_the_prefix_the_staged_steps_allow() {
        let refused = [
            record_of(&[(RmField::PptLimit, 0.99)]),
            record_of(&[(RmField::PptLimit, -3.0e38)]),
            record_of(&[(RmField::TdcLimit, 0.0), (RmField::HtcLimit, 0.0)]),
            a_record_with_limits_no_cpu_has(),
            the_record_of_2026_11_06(),
        ]
        .into_iter()
        .chain(every_record_of_2026_11_08_to_10());
        let mut kinds = (0, 0);
        for record in refused {
            let refusal = judge(record.clone()).expect_err("refused");
            match refusal {
                Refusal::Implausible(_) => kinds.0 += 1,
                Refusal::Unfilled => kinds.1 += 1,
            }
            assert!(
                refusal.detail().starts_with(NOT_READINGS),
                "{record:?}: {refusal:?}"
            );
        }
        assert_eq!(kinds, (4, 21), "both kinds of refusal");
    }

    /// Item 292 review I1: the staged steps allow a refusal after a verified start by the state event the broker
    /// writes for it, "rmsdk: Unavailable (Transient): " and the detail: the module lists that start with
    /// [`NOT_READINGS`], so a change of the prefix here that the module misses fails here.
    #[test]
    fn the_staged_steps_allow_the_refusals_by_their_prefix() {
        let module = include_str!("../../../../scripts/admin/PerfyAdmin.psm1");
        let allowed = format!("'rmsdk: Unavailable (Transient): {NOT_READINGS}'");
        assert!(module.contains(&allowed), "{allowed}");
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

    /// Item 292 (D4, BC-08): beside a reading that is not 0, each reading and clock setting of exactly 0 (or -0) is a
    /// field the SDK did not fill: dropped, the rest kept; any other value, a sub-zero Tctl and a value out of every
    /// range included, is kept as read (DEC-125).
    #[test]
    fn each_reading_of_exactly_0_is_dropped_and_any_other_kept() {
        for kept in READINGS {
            let judged = judge(zeros_but(kept, 1.25)).expect("kept");
            for field in READINGS.iter().chain(&CLOCK_SETTINGS) {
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
        // Beside a value out of every range (kept, flagged by the collector), the 0 °C goes.
        let garbage = judge(record_of(&[
            (RmField::Temperature, 0.0),
            (RmField::PptValue, 3.0e38),
            (RmField::TdcLimit, 3_910.9),
        ]))
        .expect("kept");
        assert_eq!(garbage.get(RmField::Temperature), None);
        assert_eq!(garbage.get(RmField::PptValue), Some(3.0e38));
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

    #[test]
    fn helper_arguments_name_the_sdk_bin_folder_only() {
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            parse_args(&args(&["rmsdk", "--sdk-dir", r"C:\SDK\bin"])).unwrap(),
            r"C:\SDK\bin"
        );
        for bad in [
            args(&["rmsdk"]),
            args(&["pawnio", "--sdk-dir", r"C:\SDK\bin"]),
            args(&["rmsdk", "--sdk-dir", r"C:\SDK"]),
            args(&["rmsdk", "--sdk-dir", r"C:\SDK\bin", "--x"]),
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
