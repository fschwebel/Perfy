//! The PawnIO helper, `perfy-broker --helper pawnio --modules-dir <dir> --pawnio-dir <dir>` (M9.5,
//! security-architecture.md §6 and §7, sensors.md §10, gate items SG5-02 to SG5-05). The broker creates it like
//! the Ryzen Master helper: a child in a job, the helper mitigation set at creation (here with the dynamic-code
//! prohibition and the Win32k disable, which PawnIOLib does not need), a System32-only `PATH`, the install folder
//! as working folder and two anonymous pipes. It runs the driver pre-flight and the service snapshots around the
//! start. The helper, in this order:
//!
//! 1. takes its channel and checks its arguments (plain local folders);
//! 2. removes every privilege but SeChangeNotifyPrivilege;
//! 3. loads `PawnIOLib.dll` from the PawnIO folder through the vendor loader with the pinned SHA-256, version and
//!    signer ([`super::pins::PAWNIO`]; it imports `ntdll` and `kernel32` only) and audits the modules;
//! 4. reads the pinned module files of the buses it uses on this CPU ([`modules_to_load`] through
//!    [`Devices::served`]: LpcIO on any vendor, AMDFamily17 on `AuthenticAMD` families 17h-1Ah, SmbusPIIX4 on
//!    `AuthenticAMD`; N3B-F03, N4-BRK-02) through held handles (admin-only file and folders, size, SHA-256);
//! 5. opens the bus mutexes the broker created (`Global\Access_ISABUS.HTP.Method`, `Global\Access_PCI`,
//!    `Global\Access_SMBUS.HTP.Method`; production names only, nothing can inject another name);
//! 6. opens one PawnIO executor per module and loads its module while holding that module's bus mutex (the
//!    SMBus module's initialisation reads the controller; a wait that timed out is tried once more
//!    [`CONTENDED_RETRY`] later, [`with_bus_retried`]);
//! 7. detects the devices, each under its bus mutex: the NCT6687D Super I/O and its monitor base, the CPU's Tctl
//!    and valid CCD registers, the SPD5118 hubs on SMBus port 0 (a detection whose mutex wait timed out is tried
//!    once more [`CONTENDED_RETRY`] later, DEC-118); a bus whose module does not serve the CPU (SMN and the FCH
//!    SMBus on another vendor than `AuthenticAMD`, SMN outside families 17h-1Ah) is never waited for and its
//!    device is absent with the reason ([`Devices::served`], N3B-F03); audits the modules again, sends the
//!    devices line and reports `Running` with its evidence (the detection's values are not sent; each bus's next
//!    cycle is one period later). A module call that fails at a bus's detection (a non-fatal error) is that bus's
//!    first failed cycle (item 472, R452-F6): the start goes on with no status for it, the devices line names the
//!    device `?`, and the loop's next cycle of the bus detects it again, so that a bus that keeps failing is held
//!    after [`MAX_FAILED_CYCLES`] failed cycles in a row (step 8) while the others read. A fatal error, or failed
//!    detections that leave no other bus nor the IntelMSR lane to read, still end the start with `Unavailable`
//!    (`NotSupported`) and the first error, and the supervisor's backoff applies. A start that leaves nothing to read
//!    without a failed detection (every device absent: an Intel PC whose board has another Super I/O chip) ends with
//!    `Unavailable` (`NotSupported`), [`NOTHING_TO_READ`] and the devices line, after the chip IDs line as a
//!    `Starting` status, which the supervisor writes as their event: no `Running` (review R476a, R476-A1).
//!    With load's status, the first start sends four statuses, the supervisor's whole status burst, and a `Resume`
//!    three (N3F-F01), the first of them [`RESUME_QUIET`] after the helper's last status (N4-BRK-03). The chip ID
//!    words the Super I/O detection read ([`ChipIds`], HRS-5) follow as one more `Running` status, sent once
//!    [`RESUME_QUIET`] has passed since the last status (the start's statuses use the supervisor's whole burst); the
//!    broker writes them as an event (when they differ from the last line it wrote) and publishes nothing. The line is
//!    a status like the others, so a `Resume` that comes less than [`RESUME_QUIET`] after it detects up to 1 s later
//!    than it would without the line (the calls and their order are the same; R429-F04);
//! 8. reads at most every [`SUPERIO_PERIOD`], [`CPU_PERIOD`] and [`DIMM_PERIOD`], each cycle under its bus mutex
//!    with a bounded wait ([`LOCK_WAIT`]; after a timeout the cycle is tried once more [`CONTENDED_RETRY`] later
//!    when that try's wait ends before the bus's next cycle ([`retry_time`]), and a timeout that is not retried
//!    sends a `contended` sample and skips the period; an abandoned mutex detects that bus's device again; a device
//!    found absent, or the DIMM bus without a hub, waits for no mutex and sends nothing until the next start or
//!    `Resume`, R476-A2), within
//!    a call budget ([`MAX_CALLS_PER_SECOND`], a fuse against a loop, checked for each whole sequence before its
//!    first call: a slot's detection, one EC register, a CPU or DIMM cycle); audits the modules every
//!    [`AUDIT_EVERY`]; a bus whose cycles fail [`MAX_FAILED_CYCLES`] times in a row is held until the next
//!    start or `Resume` while the other buses keep reading (item 452), and the helper ends when nothing is
//!    left to read (`Transient` after a hold; without one, `NotSupported` as a start with nothing to read, R476-A1);
//!    after [`LIVENESS`] without a record it sends the state in force again, `Running` without a detail or the
//!    `Unavailable` status of a failed cycle in force, so that a helper whose only reading is slower than the
//!    supervisor's heartbeat (the DIMMs alone) or still detected (a Tctl of zeros) is not judged hung (R476-A1);
//!    each hold is named, with the error of the bus's last failed cycle, in one more `Running`
//!    status ([`held_detail`], item 473, R452-F3), sent under the chip IDs line's rule (once [`RESUME_QUIET`] has
//!    passed since the last status and while no failed cycle is in force; a `Resume` before that drops it), which
//!    the broker writes as an event of its own and publishes to no client;
//! 9. on `Resume` detects every device again as in step 7 (holds and counts of failed cycles end; a detection that
//!    fails is a bus's first failed cycle), once the running budget second has ended and [`RESUME_QUIET`] has
//!    passed since the helper's last status; on `Stop` or a closed broker end: audit, close the executors, exit.
//!
//! On a `GenuineIntel` CPU an IntelMSR lane ([`super::intel_msr`]) reads seven MSRs every [`intel_msr::MSR_PERIOD`]
//! without a bus mutex (its first cycle runs in step 7, after the bus detections, so that the devices line names
//! the MSRs that fail, as the mask after `msr=<cores>!`); AMDFamily17 and SmbusPIIX4 are loaded only on
//! `AuthenticAMD` (AMDFamily17 only on families 17h-1Ah), and the CPU and SMBus buses are not waited for on another
//! vendor. IntelMSR has no pin yet, so the
//! lane's device stays absent and the lane makes no call. On an AMD CPU there is no lane: the helper's calls and
//! records are those of M9 (`the_amd_run_matches_the_golden_...`).
//!
//! Every module call is a [`Call`] of the compile-time allow-list ([`super::pawnio_calls`]), made through a
//! [`Session`] that exists only while its bus mutex is held and refuses a call of another bus. The only hardware
//! writes are the index and page selections the allow-list documents; Perfy makes no SMBus write, no MSR write
//! (IntelMSR reads only), no SMU command and no fan control. Side-effect checks: the EC page register must read free before each read and is
//! left free after it, and the configuration mode is left after each detection, on every path, after a failed
//! call too (SG5-F04: these two restoring calls are made outside the budget); the SMBus port must still be port 0 before each DIMM cycle (another tool may have moved it:
//! the cycle is skipped).
//!
//! [`run`] holds the sequence after the vendor code is loaded, over the [`Exec`], [`Locks`], [`Channel`] and
//! [`Clock`] traits, so that the default tier drives it with a simulated board; nothing in the tests opens the
//! PawnIO device.

use super::intel_msr::{self, IntelLane};
use super::pawnio_calls::{
    Bus, Call, ConfigWord, Key, MonitorBase, MonitorRegister, Page, Slot, SmnRegister, SpdAddress,
    SpdRegister,
};
use super::pins::{Module, PAWNIO};
use super::rmsdk_helper::{Channel, Clock, Failure, SystemClock, evidence, exit, refusal_reason};
use perfy_model::board::{self, nct6687, range, spd5118, zen_thermal};
use perfy_model::status::ReasonCode;
use perfy_wire::broker::{
    BoardGroup, BoardSample, Body, COMMAND_LEN, Command, Record, Source, State, Status,
};
use std::collections::{BTreeMap, VecDeque};
use std::io::Write as _;
use std::time::{Duration, Instant};

/// Super I/O cycle (temperatures, voltages, fans; on the MSI profile 70 EC registers and, since item 309 ING-10, the
/// high bytes of its 34 two-byte inputs read again: 104 EC reads, about 624 port calls when the EC is idle).
pub const SUPERIO_PERIOD: Duration = Duration::from_secs(2);
/// CPU temperature cycle (Tctl and the CCDs: up to 9 SMN reads).
pub const CPU_PERIOD: Duration = Duration::from_secs(1);
/// DIMM temperature cycle (sensors.md §10: 2-5 s).
pub const DIMM_PERIOD: Duration = Duration::from_secs(5);
/// Longest wait for a bus mutex; then the cycle is retried once ([`CONTENDED_RETRY`]) or skipped as contended.
pub const LOCK_WAIT: Duration = Duration::from_millis(100);
/// The retry of a cycle whose bus mutex stayed held for the whole wait, after that wait: the Ryzen Master
/// helper's retry, so that a short hold by another tool holding the bus lock (HWiNFO, a board vendor's utility)
/// does not cost the whole period.
pub const CONTENDED_RETRY: Duration = super::rmsdk_helper::CONTENDED_RETRY;
/// The latest a retry may run after its time (R20-F01): later, the loop stalled, and the retry is dropped as
/// contended. A Super I/O retry then starts at most 0.85 s after the timed-out attempt began (0.1 s wait, 0.25 s
/// retry delay, 0.5 s) and calls by 0.95 s, so its budget second ends by 1.95 s, before the next Super I/O cycle
/// ([`SUPERIO_PERIOD`] after that attempt); the delays of one loop pass (other buses' waits and cycles) stay well
/// below it.
pub const RETRY_LATE: Duration = Duration::from_millis(500);
/// Most module calls in one second: a fuse that ends a helper whose loop went wrong.
pub const MAX_CALLS_PER_SECOND: u32 = 2000;
/// Polls of the EC page register for "free" before one register read is given up.
pub const EC_WAIT_POLLS: u32 = 16;
/// Most budgeted calls of one Super I/O cycle's reads (item 309, ING-10): a controller busy enough that the next
/// register read could take the cycle past it ends the cycle's reads there, as a controller that stays busy does,
/// and the values read are sent. It keeps the fuse from tripping on a busy controller: with every register read
/// free only at its last poll ([`EC_READ_CALLS`] each), the MSI profile's 104 reads would take 2 080 calls, over
/// [`MAX_CALLS_PER_SECOND`]. The cap leaves 200 calls of the second to what can share it, 116 at most: the Super
/// I/O detection that precedes the cycle at a start (16 for both slots), the CPU and DIMM detections or cycles (9
/// and 18), the IntelMSR lane (2n + 5 for n cores, 53 with the 24 cores a record carries) and one more EC read (20).
/// With up to 12 busy polls before every read, the 104 reads stay under it.
pub const SUPERIO_CYCLE_CALLS: u32 = 1800;
/// Super I/O images refused in a row (all 0xFF or the ATX rails at 0 V) after which the Super I/O is absent until the
/// next start or `Resume` (item 309 security review L1): 30 s of 2 s cycles. Each refusal detects the chip again
/// (the configuration mode and the BAR scan's device selections), which a monitor that stops answering for a moment
/// (a reset or a resume, after which `Resume` detects again anyway) needs once or twice; a refusal that lasts 30 s is
/// a monitor that does not give readings, and detecting it every 2 s would make those selections without end. Once
/// absent this way, the Super I/O makes no call (no mutex wait either) and its groups are still sent without values
/// each period, so that its series stay SOURCE_ERROR (N1).
pub const SUPERIO_REFUSAL_LIMIT: u32 = 15;
/// Detections in a row whose Tctl register reads 0 (not filled yet) after which the CPU is absent until the next start
/// or `Resume` (security review of item 309, L3): 30 s of 1 s cycles. A register of zeros is not the wrong register
/// (an implausible Tctl is, and leaves the CPU absent at once), so it is read again at the next cycles, one SMN read
/// each, as long as a monitor that is still starting needs, and no longer.
pub const TCTL_UNFILLED_LIMIT: u32 = 30;
/// Consecutive failed cycles (call errors, not contention) of one bus after which that bus is held: its device is
/// absent until the next start or `Resume`, it makes no call and no mutex wait, and its groups are sent without
/// values each period, while the other buses keep reading (item 452, review 447 E-01: one counter served every
/// bus, so a bus failing every cycle beside one that worked never ended the helper, and the source turned
/// Unavailable and Running again every second). The helper exits when no bus nor lane is left to read, and
/// after as many failed cycles of the IntelMSR lane. A start or `Resume` ends the holds and starts the counts
/// again; a bus that still fails at its detection there counts that as its first failed cycle while the others
/// read (item 472, R452-F6), so it is held again after this many failures in a row.
pub const MAX_FAILED_CYCLES: u32 = 5;
// Review of items 472 and 473, R-5: `start` ignores what `Devices::fail` returns, because a start's failed detection,
// one failure after the counts are cleared, never holds a bus. That holds only while the limit is at least 2: at 1,
// the start would hold the bus (its device absent) without the loop's handling of a hold, such as its held-bus line.
const _: () = assert!(MAX_FAILED_CYCLES >= 2);
/// Module audit while sampling (SG3A-F06).
pub const AUDIT_EVERY: Duration = Duration::from_secs(600);
/// How often the helper looks for a command while it waits.
pub const COMMAND_POLL: Duration = Duration::from_millis(100);
/// The least time from the helper's last status to a `Resume`'s first (N4-BRK-03, BC-2650): the time the supervisor's
/// status bucket takes to fill again from empty (`StatusBucket`: 4 a second, burst 4, so 1 s). The loop can send a
/// status per bus in one pass, so without it a `Resume`'s three statuses could follow two loop statuses within a
/// quarter of a second and exceed the burst; after it they fit, with one status to spare.
pub const RESUME_QUIET: Duration = Duration::from_micros(
    1_000_000 / super::supervisor::StatusBucket::RATE * super::supervisor::StatusBucket::BURST,
);
/// The longest the loop sends nothing (review R476a, R476-A1): after this much silence it sends the state in force
/// again, `Running` without a detail or the `Unavailable` status of a failed cycle in force, which the supervisor
/// neither publishes again nor writes as an event. A helper whose only reading has a longer period (the DIMMs alone,
/// every [`DIMM_PERIOD`]) or whose only device is still being detected (a Tctl register of zeros) was killed as hung
/// by the supervisor's heartbeat (3 s). One second below the heartbeat, the margin a helper that reads the Super I/O
/// alone has; at least [`RESUME_QUIET`], so the status finds the supervisor's status bucket full again.
pub const LIVENESS: Duration = Duration::from_secs(2);
const _: () = assert!(
    LIVENESS.as_millis() + 1000 <= super::supervisor::Timings::PRODUCTION.heartbeat.as_millis()
        && LIVENESS.as_micros() >= RESUME_QUIET.as_micros()
);
/// The start of the detail of the `Unavailable` (`NotSupported`) status of a helper with nothing to read, followed by
/// the devices line (R476-A1).
pub const NOTHING_TO_READ: &str = "nothing to read: ";

/// A failed module call: the HRESULT (or 0) and what was called.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallError {
    pub code: u32,
    pub detail: String,
    /// The helper cannot continue (a call of the wrong bus, the call budget): exit.
    pub fatal: bool,
}

/// The executors of the three modules, behind the allow-list.
pub trait Exec {
    /// Runs one allow-listed call; returns its output cells (unused ones zero).
    fn call(&mut self, call: Call) -> Result<[u64; 3], CallError>;
}

/// How a bus mutex was obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grant {
    Clean,
    /// Its previous owner ended while holding it: the device's state is unknown.
    Abandoned,
}

/// Why a bus could not be used this cycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Contention {
    /// Another holder kept the mutex for the whole wait.
    TimedOut,
    /// The wait failed.
    Failed(String),
}

/// The bus mutexes.
pub trait Locks {
    /// Runs `f` while the mutex of `bus` is held (released when `f` returns).
    fn with_bus<R>(&mut self, bus: Bus, f: impl FnOnce(Grant) -> R) -> Result<R, Contention>;
}

/// The call budget of one second.
#[derive(Debug)]
pub struct Budget {
    window: Option<Instant>,
    calls: u32,
}

impl Budget {
    fn new() -> Budget {
        Budget {
            window: None,
            calls: 0,
        }
    }

    /// A fresh budget for the tests of sibling modules (N3B-F05: production budgets are the [`Hardware`]'s own).
    #[cfg(test)]
    pub(super) fn for_tests() -> Budget {
        Budget::new()
    }

    /// Reserves `calls` calls of the second of `now` for one sequence: `false` (nothing reserved) when they would
    /// exceed [`MAX_CALLS_PER_SECOND`].
    fn reserve(&mut self, now: Instant, calls: u32) -> bool {
        match self.window {
            Some(start) if now.saturating_duration_since(start) < Duration::from_secs(1) => {}
            _ => {
                self.window = Some(now);
                self.calls = 0;
            }
        }
        let total = self.calls.saturating_add(calls);
        if total > MAX_CALLS_PER_SECOND {
            return false;
        }
        self.calls = total;
        true
    }

    /// Gives back the calls a sequence reserved and did not make.
    fn refund(&mut self, calls: u32) {
        self.calls = self.calls.saturating_sub(calls);
    }

    /// The time left at `now` in a second that already holds calls (zero otherwise).
    fn left(&self, now: Instant) -> Duration {
        match self.window {
            Some(start) if self.calls > 0 => {
                (start + Duration::from_secs(1)).saturating_duration_since(now)
            }
            _ => Duration::ZERO,
        }
    }
}

/// Most calls of one slot's Super I/O detection: the slot select, the two enter keys, the chip ID, the monitor
/// device select, the two base reads and the BAR scan (the exit key is a restoring call).
pub const SLOT_CALLS: u32 = 8;
/// Most calls of one EC register read: the page-register polls, the release before, the page, the index and the
/// data (the release after it is a restoring call).
pub const EC_READ_CALLS: u32 = EC_WAIT_POLLS + 4;

/// The calls of one bus while its mutex is held, or of the IntelMSR lane (no bus): the only way to reach the
/// executors. A session refuses every call whose bus differs from its own (a bus call in the lane, an MSR read
/// under a bus mutex).
pub struct Session<'a, E: Exec> {
    exec: &'a mut E,
    bus: Option<Bus>,
    budget: &'a mut Budget,
    now: Instant,
    /// Calls left in the running sequence ([`Session::sequence`]); 0 outside a sequence.
    reserved: u32,
    /// Budgeted calls made through this session (restoring calls excluded).
    made: u32,
}

impl<'a, E: Exec> Session<'a, E> {
    /// Private to this module (N3B-F05): production sessions are made only by [`Hardware::cycle`], inside
    /// `locks.with_bus` while that bus's mutex is held, and by [`Hardware::msr_cycle`] without a bus.
    fn new(
        exec: &'a mut E,
        bus: Option<Bus>,
        budget: &'a mut Budget,
        now: Instant,
    ) -> Session<'a, E> {
        Session {
            exec,
            bus,
            budget,
            now,
            reserved: 0,
            made: 0,
        }
    }

    /// A session over a fake executor for the tests of sibling modules (the IntelMSR lane's).
    #[cfg(test)]
    pub(super) fn for_tests(
        exec: &'a mut E,
        bus: Option<Bus>,
        budget: &'a mut Budget,
        now: Instant,
    ) -> Session<'a, E> {
        Session::new(exec, bus, budget, now)
    }
}

impl<E: Exec> Session<'_, E> {
    fn wrong_bus(&self, call: Call) -> Option<CallError> {
        (call.bus() != self.bus).then(|| CallError {
            code: 0,
            detail: match self.bus {
                Some(bus) => format!("{call:?} outside the {bus:?} bus session"),
                None => format!("{call:?} outside the IntelMSR session (no bus)"),
            },
            fatal: true,
        })
    }

    /// Runs `f`, a sequence of at most `calls` module calls, with the budget checked for the whole sequence
    /// before its first call (SG5-F04): the fuse ends a runaway helper between two sequences, never between a
    /// selection and its release. What the sequence did not use is given back. Sequences do not nest.
    pub fn sequence<R>(
        &mut self,
        calls: u32,
        f: impl FnOnce(&mut Self) -> Result<R, CallError>,
    ) -> Result<R, CallError> {
        if self.reserved != 0 || !self.budget.reserve(self.now, calls) {
            return Err(CallError {
                code: 0,
                detail: format!(
                    "a sequence of {calls} calls would exceed {MAX_CALLS_PER_SECOND} module calls in a second"
                ),
                fatal: true,
            });
        }
        self.reserved = calls;
        let r = f(self);
        let unused = std::mem::take(&mut self.reserved);
        self.budget.refund(unused);
        r
    }

    /// One allow-listed call of the running sequence; a call of another bus, outside a sequence or beyond what
    /// the sequence reserved is refused (fatal).
    pub fn call(&mut self, call: Call) -> Result<[u64; 3], CallError> {
        if let Some(e) = self.wrong_bus(call) {
            return Err(e);
        }
        if self.reserved == 0 {
            return Err(CallError {
                code: 0,
                detail: format!("{call:?} outside the calls its sequence reserved"),
                fatal: true,
            });
        }
        self.reserved -= 1;
        self.made = self.made.saturating_add(1);
        self.exec.call(call)
    }

    /// A restoring call, made on every exit path of its sequence, after a failed call too, and outside the
    /// budget (SG5-F04): only the configuration-mode exit key and the release of the EC page register.
    fn restore(&mut self, call: Call) -> Result<(), CallError> {
        if let Some(e) = self.wrong_bus(call) {
            return Err(e);
        }
        if !matches!(
            call,
            Call::ConfigKey(_, Key::Exit) | Call::EcPage(_, Page::Free)
        ) {
            return Err(CallError {
                code: 0,
                detail: format!("{call:?} is not a restoring call"),
                fatal: true,
            });
        }
        self.exec.call(call).map(|_| ())
    }

    /// The low byte of the first output.
    fn byte(&mut self, call: Call) -> Result<u8, CallError> {
        Ok(self.call(call)?[0].to_le_bytes()[0])
    }

    /// The low word of the first output.
    fn word(&mut self, call: Call) -> Result<u16, CallError> {
        let b = self.call(call)?[0].to_le_bytes();
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
}

/// The detected Super I/O.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SuperIo {
    pub slot: Slot,
    pub base: MonitorBase,
    pub chip: u16,
}

/// What is known of the device on one bus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Device<T> {
    /// Not detected yet, or to detect again (after a resume or an abandoned mutex).
    Unknown,
    /// Detection found nothing usable (the reason, for the evidence).
    Absent(String),
    Present(T),
}

/// The devices of the three buses.
#[derive(Debug, Clone, PartialEq)]
pub struct Devices {
    pub superio: Device<SuperIo>,
    /// The valid CCD registers (Tctl is always read when the CPU is an AMD family 17h-1Ah part).
    pub cpu: Device<Vec<SmnRegister>>,
    pub dimms: Device<Vec<SpdAddress>>,
    /// The CPUID vendor string: the CPU bus reads SMN on `AuthenticAMD` only.
    pub vendor: String,
    /// CPU family and model (`perfy_win::cpu::identity`), which choose the CCD registers.
    pub cpu_id: (u32, u32),
    /// The Super I/O layout of the board (`nct6687::profile_for` of its SMBIOS product, [`board_product`]; item 309,
    /// ING-04): MSI 800-series boards read their checked layout, any other board the inputs the chip defines.
    pub profile: &'static nct6687::Profile,
    /// Super I/O images refused in a row ([`Cycle::Refused`]); at [`SUPERIO_REFUSAL_LIMIT`] the Super I/O is absent
    /// until the next start or `Resume`.
    pub superio_refusals: u32,
    /// The chip IDs the last Super I/O detection read, until the loop reports them ([`ChipIds::detail`]; HRS-5).
    pub chip_ids: Option<ChipIds>,
    /// CPU detections in a row whose Tctl register read 0; at [`TCTL_UNFILLED_LIMIT`] the CPU is absent until the
    /// next start or `Resume`.
    pub tctl_unfilled: u32,
    /// Failed cycles in a row of each bus ([`bus_slot`]); at [`MAX_FAILED_CYCLES`] the bus is held (item 452).
    pub failed_cycles: [u32; 3],
    /// Why the board product is not known, for the start's first status ([`Devices::detecting_detail`]; security
    /// review of item 309, N3): the SMBIOS read failed, or the table names no board product. `None` when it is known.
    pub board_note: Option<String>,
    /// Test builds only: read the CCD registers of an unchecked layout too (cpu-support.md §3.2, CS-B5), so that
    /// the code path of the Zen 2 to Zen 4 rows is tested with the simulated board. Production reads checked
    /// layouts only, and the allow-list still refuses every offset but 0x308.
    #[cfg(test)]
    pub unchecked_ccd_layouts: bool,
}

impl Devices {
    pub fn new(vendor: &str, cpu_id: (u32, u32), profile: &'static nct6687::Profile) -> Devices {
        Devices {
            superio: Device::Unknown,
            cpu: Device::Unknown,
            dimms: Device::Unknown,
            vendor: vendor.to_owned(),
            cpu_id,
            profile,
            superio_refusals: 0,
            chip_ids: None,
            tctl_unfilled: 0,
            failed_cycles: [0; 3],
            board_note: None,
            #[cfg(test)]
            unchecked_ccd_layouts: false,
        }
    }

    /// The Super I/O layout of the board, from the SMBIOS read (`nct6687::profile_for` of [`board_product`]), and
    /// why the product is not known when it is not ([`Devices::board_note`]): the cause of a failed read (security
    /// review of item 309, N3), or a table without a board product.
    pub fn set_board(&mut self, table: perfy_win::error::Result<perfy_win::smbios::Table>) {
        let (product, note) = match table {
            Ok(t) => match board_product(&t) {
                Some(p) => (Some(p), None),
                None => (None, Some("no board product in SMBIOS".to_owned())),
            },
            Err(e) => (None, Some(smbios_cause(&e))),
        };
        self.profile = nct6687::profile_for(product.as_deref());
        self.board_note = note;
    }

    /// The detail of the start's first status: the Super I/O layout, and why the board product is not known when it
    /// is not, in at most the wire's 64 printable characters (`detecting the devices; Super I/O layout MSI
    /// 800-series`, `detecting the devices; layout common; SMBIOS error 0x00000005`).
    pub fn detecting_detail(&self) -> String {
        let layout = self.profile.layout;
        let text = match &self.board_note {
            None => format!("detecting the devices; Super I/O layout {layout}"),
            Some(note) => format!("detecting the devices; layout {layout}; {note}"),
        };
        text.chars()
            .map(|c| if (' '..='~').contains(&c) { c } else { '?' })
            .take(perfy_wire::broker::DETAIL_LEN)
            .collect()
    }

    /// After a CPU detection: a Tctl register of zeros left the CPU unknown (security review of item 309, L3), and after
    /// [`TCTL_UNFILLED_LIMIT`] such detections in a row it is absent until the next start or `Resume`.
    fn note_tctl_detection(&mut self) {
        if self.cpu != Device::Unknown {
            self.tctl_unfilled = 0;
            return;
        }
        self.tctl_unfilled = self.tctl_unfilled.saturating_add(1);
        if self.tctl_unfilled >= TCTL_UNFILLED_LIMIT {
            self.cpu = Device::Absent(format!(
                "the Tctl register read 0 at {} detections in a row",
                self.tctl_unfilled
            ));
        }
    }

    /// A refused Super I/O image (item 309 security review M1, L1): the chip is detected again at the next cycle,
    /// and after [`SUPERIO_REFUSAL_LIMIT`] refusals in a row it is absent, with `why`, until the next start or
    /// `Resume`.
    fn refuse_superio(&mut self, why: &str) -> Cycle {
        self.superio_refusals = self.superio_refusals.saturating_add(1);
        self.superio = if self.superio_refusals >= SUPERIO_REFUSAL_LIMIT {
            Device::Absent(format!(
                "the Super I/O image was refused {} times in a row: {why}",
                self.superio_refusals
            ))
        } else {
            Device::Unknown
        };
        Cycle::Refused
    }

    /// The CCD register offset of this CPU: a checked layout only (test builds may ask for an unchecked one).
    pub fn ccd_offset(&self) -> Option<u32> {
        let (family, model) = self.cpu_id;
        #[cfg(test)]
        if self.unchecked_ccd_layouts {
            return zen_thermal::ccd_layout(family, model).map(|l| l.offset);
        }
        zen_thermal::ccd_offset(family, model)
    }

    /// Item 452: whether `bus` is held after [`MAX_FAILED_CYCLES`] failed cycles in a row.
    pub fn held(&self, bus: Bus) -> bool {
        self.failed_cycles
            .get(bus_slot(bus))
            .is_some_and(|n| *n >= MAX_FAILED_CYCLES)
    }

    /// Item 452: a failed cycle of `bus` (a call error, not contention). At [`MAX_FAILED_CYCLES`] in a row the bus
    /// is held, its device absent with the last error, until the next start or `Resume` ([`Devices::clear_failures`]).
    /// Returns whether it is held now.
    fn fail(&mut self, bus: Bus, detail: &str) -> bool {
        let Some(n) = self.failed_cycles.get_mut(bus_slot(bus)) else {
            return false;
        };
        *n = n.saturating_add(1);
        if *n < MAX_FAILED_CYCLES {
            return false;
        }
        let why = format!("{n} failed cycles in a row: {detail}");
        match bus {
            Bus::Isa => self.superio = Device::Absent(why),
            Bus::Pci => self.cpu = Device::Absent(why),
            Bus::Smbus => self.dimms = Device::Absent(why),
        }
        true
    }

    /// Item 452: whether a bus that is not held has failed cycles in a row that no read has ended yet (a contended,
    /// timed-out or refused cycle neither adds to the count nor ends it).
    fn failing(&self) -> bool {
        self.failed_cycles
            .iter()
            .any(|n| *n > 0 && *n < MAX_FAILED_CYCLES)
    }

    /// Item 472: whether `bus` has no failed cycle in its count (at a start, which clears the counts first: its
    /// detection did not fail).
    fn clean(&self, bus: Bus) -> bool {
        self.failed_cycles
            .get(bus_slot(bus))
            .is_some_and(|n| *n == 0)
    }

    /// Item 452: a cycle of `bus` that read its device; its count of failed cycles starts again.
    fn succeeded(&mut self, bus: Bus) {
        if let Some(n) = self.failed_cycles.get_mut(bus_slot(bus)) {
            *n = 0;
        }
    }

    /// Item 452: whether `bus` has a device to read or to detect: its module serves this CPU, it is not held, and
    /// its device is not absent (a Super I/O held after its refusals is absent) nor, for the DIMMs, present without
    /// a hub (`dimm=0`: its cycles read nothing; review of item 452, M1).
    fn readable(&self, bus: Bus) -> bool {
        self.served(bus).is_ok()
            && !self.held(bus)
            && match bus {
                Bus::Isa => !matches!(self.superio, Device::Absent(_)),
                Bus::Pci => !matches!(self.cpu, Device::Absent(_)),
                Bus::Smbus => match &self.dimms {
                    Device::Unknown => true,
                    Device::Present(d) => !d.is_empty(),
                    Device::Absent(_) => false,
                },
            }
    }

    /// Item 452: a start or `Resume` reads every bus again: the holds and counts of failed cycles end (an abandoned
    /// mutex, which [`Devices::forget`] handles, keeps them: review of item 452, L4).
    fn clear_failures(&mut self) {
        self.failed_cycles = [0; 3];
    }

    fn forget(&mut self, bus: Bus) {
        match bus {
            Bus::Isa => {
                self.superio = Device::Unknown;
                self.superio_refusals = 0;
            }
            Bus::Pci => {
                self.cpu = Device::Unknown;
                self.tctl_unfilled = 0;
            }
            Bus::Smbus => self.dimms = Device::Unknown,
        }
    }

    /// Whether the module of `bus` serves this CPU (N3B-F03): the Super I/O (LpcIO) on any vendor, SMN
    /// (AMDFamily17) on an `AuthenticAMD` CPU of families 17h-1Ah, the FCH SMBus (SmbusPIIX4) on `AuthenticAMD`.
    /// `Err` holds the reason a bus is not used, which its device's evidence keeps. The same predicate chooses the
    /// modules to load ([`modules_to_load`], N4-BRK-02), so a module is loaded exactly for the buses that are used.
    pub fn served(&self, bus: Bus) -> Result<(), String> {
        let vendor = || {
            format!(
                "CPU vendor {}",
                perfy_model::sanitize::text(&self.vendor, 16)
            )
        };
        let family = self.cpu_id.0;
        match bus {
            Bus::Isa => Ok(()),
            Bus::Pci if !Module::AmdFamily17.serves(&self.vendor) => Err(vendor()),
            Bus::Pci if !smn_family(family) => Err(format!("CPU family {family:#x}")),
            Bus::Smbus if !Module::SmbusPiix4.serves(&self.vendor) => Err(vendor()),
            Bus::Pci | Bus::Smbus => Ok(()),
        }
    }

    /// Marks the device of `bus` absent with `why` when it is not known yet.
    fn absent(&mut self, bus: Bus, why: String) {
        match bus {
            Bus::Isa if self.superio == Device::Unknown => self.superio = Device::Absent(why),
            Bus::Pci if self.cpu == Device::Unknown => self.cpu = Device::Absent(why),
            Bus::Smbus if self.dimms == Device::Unknown => self.dimms = Device::Absent(why),
            Bus::Isa | Bus::Pci | Bus::Smbus => {}
        }
    }

    /// The devices found, in at most 64 characters (the detail of the `Starting` status sent just before
    /// `Running`): `devices io=D592@0A20 ccd=2 dimm=51,53`; `none` for an absent device, `?` for one not known yet,
    /// which the loop's next cycle of its bus detects: contended at the start through the detection's retry
    /// (DEC-118), a Super I/O whose image was refused (`io=?`, security review of item 309, M1), or a CPU whose Tctl
    /// register read 0 (`ccd=?`, L3); `ccd=unchecked` for a CPU whose CCD layout is not checked, which reads Tctl
    /// only (item 342).
    pub fn evidence(&self) -> String {
        let superio = match &self.superio {
            Device::Present(s) => format!("{:04X}@{:04X}", s.chip, s.base.get()),
            Device::Absent(_) => "none".to_owned(),
            Device::Unknown => "?".to_owned(),
        };
        let cpu = match &self.cpu {
            // Item 342: a CPU whose CCD layout is not checked reads Tctl only (cpu-support.md §3.2); `unchecked`
            // tells that from a checked layout whose CCD registers gave no plausible reading (`ccd=0`).
            Device::Present(c) if c.is_empty() && self.ccd_offset().is_none() => {
                "unchecked".to_owned()
            }
            Device::Present(c) => c.len().to_string(),
            Device::Absent(_) => "none".to_owned(),
            Device::Unknown => "?".to_owned(),
        };
        let dimms = match &self.dimms {
            Device::Present(d) if d.is_empty() => "0".to_owned(),
            Device::Present(d) => d
                .iter()
                .map(|a| format!("{:02X}", a.get()))
                .collect::<Vec<_>>()
                .join(","),
            Device::Absent(_) => "none".to_owned(),
            Device::Unknown => "?".to_owned(),
        };
        format!("devices io={superio} ccd={cpu} dimm={dimms}")
    }
}

/// Super I/O detection (security-architecture.md §7: the configuration keys, the chip ID, the monitor device
/// select, the base address read twice, the module's BAR scan, the exit key), slot 0 then slot 1. Each slot is
/// one budgeted sequence; once its slot is selected, the exit key is sent on every path, after a failed call too
/// (SG5-F04), so the chip is never left in configuration mode.
///
/// Besides the device, it returns the chip ID word each probed slot answered ([`ChipIds`], HRS-5): values the
/// detection reads already, kept for the broker's event. It makes no call the detection did not make.
pub fn detect_superio<E: Exec>(
    s: &mut Session<'_, E>,
) -> Result<(Device<SuperIo>, ChipIds), CallError> {
    let mut ids = ChipIds::default();
    for slot in Slot::ALL {
        let (chip, found) = s.sequence(SLOT_CALLS, |s| {
            s.call(Call::SelectSlot(slot))?;
            let probed = probe_slot(s, slot);
            let exit = s.restore(Call::ConfigKey(slot, Key::Exit));
            let probed = probed?;
            exit?;
            Ok(probed)
        })?;
        ids.set(slot, chip);
        if let Some(device) = found {
            return Ok((device, ids));
        }
    }
    Ok((Device::Absent("no NCT6687 Super I/O".to_owned()), ids))
}

/// The chip ID words the Super I/O detection read at the two configuration slots (HRS-5): `None` for a slot the
/// detection did not probe (the second one, when an NCT6687 answered at the first).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChipIds {
    /// Slot 0x2E.
    pub first: Option<u16>,
    /// Slot 0x4E.
    pub second: Option<u16>,
}

/// The start of the detail that carries [`ChipIds`] in a `Running` status of the helper, and of the broker's event
/// text after `pawnio: `.
pub const CHIP_IDS_PREFIX: &str = "Super I/O chip IDs ";

impl ChipIds {
    fn set(&mut self, slot: Slot, chip: u16) {
        match slot {
            Slot::First => self.first = Some(chip),
            Slot::Second => self.second = Some(chip),
        }
    }

    /// `Super I/O chip IDs 0x2E=<v> 0x4E=<v>`, with `<v>` the word as `0x` and four upper-case hex digits, `none`
    /// for 0xFFFF and 0x0000 (no chip answered the entry key), `-` for a slot not probed: at most 42 printable
    /// characters, within the wire's [`perfy_wire::broker::DETAIL_LEN`].
    pub fn detail(&self) -> String {
        let word = |read: Option<u16>| match read {
            None => "-".to_owned(),
            Some(0x0000 | 0xFFFF) => "none".to_owned(),
            Some(v) => format!("{v:#06X}"),
        };
        format!(
            "{CHIP_IDS_PREFIX}0x2E={} 0x4E={}",
            word(self.first),
            word(self.second)
        )
    }

    /// Whether `detail` has exactly the shape [`ChipIds::detail`] writes (the supervisor writes its event only for
    /// such a detail).
    pub fn is_detail(detail: &str) -> bool {
        let value = |v: &str| {
            v == "-"
                || v == "none"
                || v.strip_prefix("0x").is_some_and(|h| {
                    h.len() == 4 && h.chars().all(|c| matches!(c, '0'..='9' | 'A'..='F'))
                })
        };
        detail
            .strip_prefix(CHIP_IDS_PREFIX)
            .and_then(|rest| rest.strip_prefix("0x2E="))
            .and_then(|rest| rest.split_once(" 0x4E="))
            .is_some_and(|(first, second)| value(first) && value(second))
    }
}

/// Item 473 (R452-F3): the words that name `bus` at the start of the held-bus line ([`held_detail`]).
pub fn held_name(bus: Bus) -> &'static str {
    match bus {
        Bus::Isa => "ISA bus",
        Bus::Pci => "PCI bus",
        Bus::Smbus => "SMBus",
    }
}

/// What follows the bus's name in the held-bus line.
pub const HELD_MARK: &str = " held: ";

/// The error the held-bus line names when the failed cycle gave none (a blank detail).
const HELD_NO_DETAIL: &str = "no detail";

/// Item 473 (R452-F3): the detail of the `Running` status that names a bus held after [`MAX_FAILED_CYCLES`] failed
/// cycles in a row, with the error of its last one: `ISA bus held: <error>` (`PCI bus`, `SMBus`), in printable ASCII
/// (`?` for any other character) and at most [`perfy_wire::broker::DETAIL_LEN`] characters, the error cut to fit
/// (`no detail` for a blank one). The supervisor writes it as an event ([`held_event`]) and publishes nothing; the
/// wire is unchanged.
pub fn held_detail(bus: Bus, error: &str) -> String {
    let error = if error.trim().is_empty() {
        HELD_NO_DETAIL
    } else {
        error
    };
    format!("{}{HELD_MARK}{error}", held_name(bus))
        .chars()
        .map(|c| if (' '..='~').contains(&c) { c } else { '?' })
        .take(perfy_wire::broker::DETAIL_LEN)
        .collect()
}

/// The bus and the error of `detail` when it has exactly the shape [`held_detail`] writes: one of the three names,
/// [`HELD_MARK`] and an error that is not blank, at most [`perfy_wire::broker::DETAIL_LEN`] printable characters in
/// all; `None` for anything else (the supervisor writes its event only for such a detail).
pub fn held_bus(detail: &str) -> Option<(Bus, &str)> {
    if detail.chars().count() > perfy_wire::broker::DETAIL_LEN
        || !detail.chars().all(|c| (' '..='~').contains(&c))
    {
        return None;
    }
    Bus::ALL.into_iter().find_map(|bus| {
        let error = detail
            .strip_prefix(held_name(bus))?
            .strip_prefix(HELD_MARK)?;
        (!error.trim().is_empty()).then_some((bus, error))
    })
}

/// The broker's event text after `pawnio: ` for a held bus (item 473): `the ISA bus (Super I/O) is held after 5
/// failed cycles in a row, until the next start or resume: <error>` (`PCI bus (CPU temperatures)`, `SMBus (DIMM
/// temperatures)`).
pub fn held_event(bus: Bus, error: &str) -> String {
    let what = match bus {
        Bus::Isa => "ISA bus (Super I/O)",
        Bus::Pci => "PCI bus (CPU temperatures)",
        Bus::Smbus => "SMBus (DIMM temperatures)",
    };
    format!(
        "the {what} is held after {MAX_FAILED_CYCLES} failed cycles in a row, until the next start or resume: {error}"
    )
}

/// The configuration-mode part of one slot's detection (the caller sends the exit key): the chip ID word read, and
/// the device (`None` when the slot holds no NCT6687).
fn probe_slot<E: Exec>(
    s: &mut Session<'_, E>,
    slot: Slot,
) -> Result<(u16, Option<Device<SuperIo>>), CallError> {
    s.call(Call::ConfigKey(slot, Key::Enter))?;
    s.call(Call::ConfigKey(slot, Key::Enter))?;
    let chip = s.word(Call::ReadConfigWord(ConfigWord::ChipId))?;
    if !nct6687::is_nct6687(chip) {
        return Ok((chip, None));
    }
    s.call(Call::SelectMonitorDevice)?;
    let first = s.word(Call::ReadConfigWord(ConfigWord::BaseAddress))?;
    let second = s.word(Call::ReadConfigWord(ConfigWord::BaseAddress))?;
    let base = (first == second).then(|| MonitorBase::new(first)).flatten();
    if base.is_some() {
        s.call(Call::FindBars)?;
    }
    let device = match base {
        Some(base) => Device::Present(SuperIo { slot, base, chip }),
        None => Device::Absent(format!(
            "NCT6687 at slot {slot:?} without a stable monitor base ({first:#06x}, {second:#06x})"
        )),
    };
    Ok((chip, Some(device)))
}

/// One EC register, as one budgeted sequence: wait for the page register to read free, select page 1 and the
/// index, read the data, free the page register again. `None` when the controller stayed busy. Once the page
/// register read free, it is released on every path, after a failed call too (SG5-F04).
pub fn ec_read<E: Exec>(
    s: &mut Session<'_, E>,
    base: MonitorBase,
    register: MonitorRegister,
) -> Result<Option<u8>, CallError> {
    s.sequence(EC_READ_CALLS, |s| {
        let mut free = false;
        for _ in 0..EC_WAIT_POLLS {
            if s.byte(Call::EcReadPage(base))? == nct6687::PAGE_FREE {
                free = true;
                break;
            }
        }
        if !free {
            return Ok(None);
        }
        let read = select_and_read(s, base, register);
        let release = s.restore(Call::EcPage(base, Page::Free));
        let value = read?;
        release?;
        Ok(Some(value))
    })
}

/// The page-1 part of [`ec_read`] (the caller releases the page register).
fn select_and_read<E: Exec>(
    s: &mut Session<'_, E>,
    base: MonitorBase,
    register: MonitorRegister,
) -> Result<u8, CallError> {
    s.call(Call::EcPage(base, Page::Free))?;
    s.call(Call::EcPage(base, Page::Monitor))?;
    s.call(Call::EcIndex(base, register))?;
    s.byte(Call::EcReadData(base))
}

/// What one Super I/O cycle read.
#[derive(Debug)]
pub enum SuperioRead {
    Samples(Vec<BoardSample>),
    /// Every byte read was 0xFF: the monitor's I/O range does not answer (SG5-F05); the chip is detected again.
    Floating,
    /// Every ATX rail of the profile read 0 V (`nct6687::rails_at_zero`, item 309, ING-05): not a reading; the chip
    /// is detected again.
    RailsAtZero,
    /// The EC page register stayed selected (busy) at the cycle's first register, so nothing was read: the bus is
    /// in use by another tool, or a page register a dead tool left selected; the cycle is contended (SG5-F17).
    Busy,
}

/// One Super I/O cycle: the profile's EC reads (`Profile::reads`: each two-byte input's high byte read again after
/// its low byte, item 309, ING-10), within [`SUPERIO_CYCLE_CALLS`], decoded into the four Super I/O groups; a
/// floating image (all bytes 0xFF) and an image whose ATX rails all read 0 V are not decoded, and an input whose
/// high byte read differently the second time is absent for the cycle (`nct6687::untorn`).
pub fn read_superio<E: Exec>(
    s: &mut Session<'_, E>,
    superio: SuperIo,
    profile: &nct6687::Profile,
) -> Result<SuperioRead, CallError> {
    let mut image = BTreeMap::new();
    let mut again = BTreeMap::new();
    let start = s.made;
    for read in profile.reads() {
        if s.made.saturating_sub(start).saturating_add(EC_READ_CALLS) > SUPERIO_CYCLE_CALLS {
            break;
        }
        let Some(register) = MonitorRegister::new(read.register) else {
            continue;
        };
        match ec_read(s, superio.base, register)? {
            Some(v) if read.again => {
                again.insert(read.register, v);
            }
            Some(v) => {
                image.insert(read.register, v);
            }
            // The controller is busy: the rest of the cycle waits for the next one; with nothing read at all,
            // the cycle is contended rather than a sample without values (SG5-F17).
            None if image.is_empty() => return Ok(SuperioRead::Busy),
            None => break,
        }
    }
    if nct6687::is_floating(profile, |a| image.get(&a).copied()) {
        return Ok(SuperioRead::Floating);
    }
    let image = nct6687::untorn(profile, &image, &again);
    if nct6687::rails_at_zero(profile, |a| image.get(&a).copied()) {
        return Ok(SuperioRead::RailsAtZero);
    }
    let r = nct6687::decode(profile, |a| image.get(&a).copied());
    Ok(SuperioRead::Samples(vec![
        BoardSample::new(BoardGroup::SuperIoTemperature, &r.temperatures),
        BoardSample::new(BoardGroup::SuperIoVoltage, &r.voltages),
        BoardSample::new(BoardGroup::SuperIoFanSpeed, &r.fan_speeds),
        BoardSample::new(BoardGroup::SuperIoFanDuty, &r.fan_duties),
    ]))
}

/// Whether AMDFamily17's SMN reads serve CPU family `family` (17h to 1Ah).
fn smn_family(family: u32) -> bool {
    (0x17..=0x1A).contains(&family)
}

/// CPU detection: an `AuthenticAMD` CPU of families 17h-1Ah only (not Hygon family 18h, cpu-support.md §4.2), with
/// no call otherwise (a second barrier: [`Hardware::cycle`] does not even wait for the bus of another CPU,
/// [`Devices::served`]); Tctl must decode to a plausible temperature (`board::plausible`), and a Tctl register whose
/// temperature bits are 0 (not filled yet) leaves the CPU unknown, to detect again ([`TCTL_UNFILLED_LIMIT`]); the CCD
/// registers of a known layout (`ccd_offset`: a checked one, [`Devices::ccd_offset`]) whose valid bit is set and whose
/// temperature is plausible. Once detected, readings are sent as decoded, inside the range or not (DEC-125).
pub fn detect_cpu<E: Exec>(
    s: &mut Session<'_, E>,
    vendor: &str,
    family: u32,
    ccd_offset: Option<u32>,
) -> Result<Device<Vec<SmnRegister>>, CallError> {
    if !Module::AmdFamily17.serves(vendor) {
        return Ok(Device::Absent(format!(
            "CPU vendor {}",
            perfy_model::sanitize::text(vendor, 16)
        )));
    }
    if !smn_family(family) {
        return Ok(Device::Absent(format!("CPU family {family:#x}")));
    }
    s.sequence(calls(1 + zen_thermal::MAX_CCDS), |s| {
        let tctl = s.call(Call::ReadSmn(SmnRegister::Tctl))?[0];
        let plausible = |t: Option<f32>| t.is_some_and(|t| board::plausible(t, range::TEMPERATURE));
        let reg = u32::try_from(tctl & 0xFFFF_FFFF).unwrap_or(0);
        // L3: a register whose temperature bits are 0 is not filled yet (ING-06): not known, detected again.
        if reg != u32::MAX && reg >> 21 == 0 {
            return Ok(Device::Unknown);
        }
        if !plausible(zen_thermal::tctl(reg)) {
            return Ok(Device::Absent(format!("Tctl register {tctl:#x}")));
        }
        let mut ccds = Vec::new();
        if let Some(offset) = ccd_offset {
            for n in 0..zen_thermal::MAX_CCDS {
                let Some(r) = SmnRegister::ccd(offset, n) else {
                    continue;
                };
                let v = u32::try_from(s.call(Call::ReadSmn(r))?[0] & 0xFFFF_FFFF).unwrap_or(0);
                if plausible(zen_thermal::ccd_temperature(v)) {
                    ccds.push(r);
                }
            }
        }
        Ok(Device::Present(ccds))
    })
}

/// A call count for [`Session::sequence`] (an impossible size reserves too much, which the budget refuses).
fn calls(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// One CPU cycle: Tctl (input 0), then each valid CCD at input 1 + its number.
pub fn read_cpu<E: Exec>(
    s: &mut Session<'_, E>,
    ccds: &[SmnRegister],
) -> Result<BoardSample, CallError> {
    s.sequence(calls(1 + ccds.len()), |s| {
        let mut values = vec![None; 1 + zen_thermal::MAX_CCDS];
        let reg = |v: u64| u32::try_from(v & 0xFFFF_FFFF).unwrap_or(0);
        if let Some(slot) = values.get_mut(0) {
            *slot = zen_thermal::tctl(reg(s.call(Call::ReadSmn(SmnRegister::Tctl))?[0]));
        }
        for &r in ccds {
            let SmnRegister::Ccd(n) = r else { continue };
            let t = zen_thermal::ccd_temperature(reg(s.call(Call::ReadSmn(r))?[0]));
            if let Some(slot) = values.get_mut(1 + usize::from(n)) {
                *slot = t;
            }
        }
        Ok(BoardSample::new(BoardGroup::CpuTemperature, &values))
    })
}

/// The SMBus controller must be the AMD FCH one at 0xB00 and on port 0 (where the DIMMs are).
fn smbus_ready<E: Exec>(s: &mut Session<'_, E>) -> Result<Result<(), String>, CallError> {
    let id = s.call(Call::SmbusIdentity)?;
    if id[1] != 0x0B00 || id[2] & 0xFFFF_FFFF != 0x790B_1022 {
        return Ok(Err(format!(
            "SMBus controller {:#x} at {:#x}",
            id[2] & 0xFFFF_FFFF,
            id[1]
        )));
    }
    let port = s.call(Call::SmbusPortQuery)?[0];
    if port != 0 {
        return Ok(Err(format!("SMBus port {port} selected, not 0")));
    }
    Ok(Ok(()))
}

/// DIMM detection: each address whose device type reads 0x51 0x18 and whose sensor is enabled. An address
/// without a device fails its transfer: not an error; a fatal error (a call the helper may not make) ends the
/// detection, as in [`read_dimms`] (SG5-F16).
pub fn detect_dimms<E: Exec>(s: &mut Session<'_, E>) -> Result<Device<Vec<SpdAddress>>, CallError> {
    s.sequence(calls(2 + 2 * spd5118::ADDRESSES.count()), |s| {
        if let Err(why) = smbus_ready(s)? {
            return Ok(Device::Absent(why));
        }
        let mut found = Vec::new();
        for a in SpdAddress::all() {
            let word = match s.call(Call::SpdRead(a, SpdRegister::DeviceType)) {
                Ok(w) => u16::try_from(w[0] & 0xFFFF).unwrap_or(0),
                Err(e) if e.fatal => return Err(e),
                // No device at this address: its transfer fails.
                Err(_) => continue,
            };
            if !spd5118::is_spd5118(word) {
                continue;
            }
            let config = s.byte(Call::SpdRead(a, SpdRegister::SensorConfig))?;
            if spd5118::sensor_enabled(config) {
                found.push(a);
            }
        }
        Ok(Device::Present(found))
    })
}

/// One DIMM cycle; `None` when the SMBus port was moved by another tool (the cycle is skipped).
pub fn read_dimms<E: Exec>(
    s: &mut Session<'_, E>,
    dimms: &[SpdAddress],
) -> Result<Option<BoardSample>, CallError> {
    s.sequence(calls(1 + dimms.len()), |s| {
        if s.call(Call::SmbusPortQuery)?[0] != 0 {
            return Ok(None);
        }
        let mut values = vec![None; spd5118::ADDRESSES.count()];
        for &a in dimms {
            let t = match s.call(Call::SpdRead(a, SpdRegister::Temperature)) {
                Ok(w) => spd5118::temperature(u16::try_from(w[0] & 0xFFFF).unwrap_or(0)),
                Err(e) if e.fatal => return Err(e),
                Err(_) => None,
            };
            if let Some(slot) = values.get_mut(usize::from(a.get().saturating_sub(0x50))) {
                *slot = t;
            }
        }
        Ok(Some(BoardSample::new(BoardGroup::DimmTemperature, &values)))
    })
}

/// The groups of a bus (for contended samples).
fn groups(bus: Bus) -> &'static [BoardGroup] {
    match bus {
        Bus::Isa => &[
            BoardGroup::SuperIoTemperature,
            BoardGroup::SuperIoVoltage,
            BoardGroup::SuperIoFanSpeed,
            BoardGroup::SuperIoFanDuty,
        ],
        Bus::Pci => &[BoardGroup::CpuTemperature],
        Bus::Smbus => &[BoardGroup::DimmTemperature],
    }
}

/// The place of `bus` in [`Devices::failed_cycles`].
fn bus_slot(bus: Bus) -> usize {
    match bus {
        Bus::Isa => 0,
        Bus::Pci => 1,
        Bus::Smbus => 2,
    }
}

/// The hardware as the loop sees it.
pub struct Hardware<E: Exec, L: Locks> {
    pub exec: E,
    pub locks: L,
    pub devices: Devices,
    /// The IntelMSR lane, on a `GenuineIntel` CPU only.
    pub intel: Option<IntelLane>,
    budget: Budget,
}

/// What one bus cycle produced.
#[derive(Debug)]
enum Cycle {
    Samples(Vec<BoardSample>),
    /// The device is absent: nothing to send.
    Nothing,
    /// The bus is in use by another tool (a busy EC page register, a moved SMBus port): the period is skipped.
    Contended,
    /// The bus mutex stayed held for the whole wait: nothing was called; the cycle may be retried.
    TimedOut,
    /// The Super I/O image was not a reading (all 0xFF, SG5-F05, or the ATX rails at 0 V, ING-05): its groups are
    /// sent without values, and the chip is detected again at the next cycle (item 309 security review M1: a
    /// refusal is the Super I/O's alone, not an error of the helper). Also the cycle of a bus held after its
    /// refusals or its failed cycles (item 452): no call, its groups without values.
    Refused,
}

impl<E: Exec, L: Locks> Hardware<E, L> {
    pub fn new(exec: E, locks: L, devices: Devices) -> Hardware<E, L> {
        Hardware {
            exec,
            locks,
            devices,
            intel: None,
            budget: Budget::new(),
        }
    }

    /// The hardware with an IntelMSR lane.
    pub fn with_intel(mut self, lane: IntelLane) -> Hardware<E, L> {
        self.intel = Some(lane);
        self
    }

    /// Item 452: whether a bus or the IntelMSR lane is left to read; without one the helper exits (the supervisor's
    /// backoff applies), as it did after five failed cycles of any bus.
    fn reads_anything(&self) -> bool {
        Bus::ALL.into_iter().any(|b| self.devices.readable(b)) || self.lane_reads()
    }

    /// Item 472: at a start, whether a bus whose detection did not fail ([`Devices::clean`]) or the IntelMSR lane is
    /// left to read; without one the start fails as before.
    fn reads_another(&self) -> bool {
        Bus::ALL
            .into_iter()
            .any(|b| self.devices.readable(b) && self.devices.clean(b))
            || self.lane_reads()
    }

    /// Whether the IntelMSR lane has a device to read.
    fn lane_reads(&self) -> bool {
        self.intel
            .as_ref()
            .is_some_and(|l| matches!(l.device, Device::Present(_)))
    }

    /// The devices line: the buses' devices, then the IntelMSR lane's part when there is a lane.
    fn evidence(&self) -> String {
        let mut line = self.devices.evidence();
        if let Some(lane) = &self.intel {
            line.push_str(&lane.evidence());
        }
        line
    }

    /// One IntelMSR cycle at `now` (no mutex): detection first when the device is unknown. `Nothing` without a
    /// lane or with its device absent.
    fn msr_cycle(&mut self, now: Instant, clock: &impl Clock) -> Result<Cycle, CallError> {
        let Hardware {
            exec,
            intel,
            budget,
            ..
        } = self;
        let Some(lane) = intel.as_mut() else {
            return Ok(Cycle::Nothing);
        };
        if matches!(lane.device, Device::Unknown) {
            lane.detect();
        }
        let IntelLane {
            pinning, device, ..
        } = lane;
        let Device::Present(cpu) = device else {
            return Ok(Cycle::Nothing);
        };
        let mut s = Session::new(exec, None, budget, now);
        intel_msr::read_cycle(&mut s, pinning.as_mut(), cpu, &|| clock.now()).map(Cycle::Samples)
    }

    /// One cycle of `bus` at `now`: detection first when the device is unknown (or the mutex was abandoned). A bus
    /// whose module does not serve this CPU ([`Devices::served`]) is not waited for and makes no call: its device is
    /// absent with the reason (N3B-F03; the next start or `Resume` forgets it and finds the same). Nor is a bus whose
    /// device was found absent, or the DIMM bus without a hub (R476-A2).
    fn cycle(&mut self, bus: Bus, now: Instant) -> Result<Cycle, CallError> {
        if let Err(why) = self.devices.served(bus) {
            self.devices.absent(bus, why);
            return Ok(Cycle::Nothing);
        }
        // N1 (security review of item 309): a Super I/O refused SUPERIO_REFUSAL_LIMIT times in a row is held, with no
        // hardware call and no mutex wait, and its groups are still sent without values each period, so that its
        // series stay SOURCE_ERROR rather than turn STALE as for a helper that stopped, until the next start or
        // `Resume` forgets it.
        if bus == Bus::Isa && self.devices.superio_refusals >= SUPERIO_REFUSAL_LIMIT {
            return Ok(Cycle::Refused);
        }
        // Item 452: a bus held after MAX_FAILED_CYCLES failed cycles in a row is held the same way.
        if self.devices.held(bus) {
            return Ok(Cycle::Refused);
        }
        // Review R476a, R476-A2: a device found absent, or DIMMs without a hub, has nothing to read until the next start
        // or `Resume` forgets it and detects it again under the mutex: no mutex wait, no call and no sample. Before, its
        // bus waited for the mutex every period, and a wait that timed out sent contended samples for a device that is
        // not there.
        if !self.devices.readable(bus) {
            return Ok(Cycle::Nothing);
        }
        let Hardware {
            exec,
            locks,
            devices,
            budget,
            ..
        } = self;
        let outcome = locks.with_bus(bus, |grant| -> Result<Cycle, CallError> {
            if grant == Grant::Abandoned {
                devices.forget(bus);
            }
            let mut s = Session::new(exec, Some(bus), budget, now);
            match bus {
                Bus::Isa => {
                    if devices.superio == Device::Unknown {
                        let (device, ids) = detect_superio(&mut s)?;
                        devices.superio = device;
                        devices.chip_ids = Some(ids);
                    }
                    match devices.superio {
                        Device::Present(io) => match read_superio(&mut s, io, devices.profile)? {
                            SuperioRead::Samples(samples) => {
                                devices.superio_refusals = 0;
                                Ok(Cycle::Samples(samples))
                            }
                            SuperioRead::Busy => Ok(Cycle::Contended),
                            SuperioRead::Floating => Ok(devices
                                .refuse_superio("its monitor registers all read 0xFF (no answer)")),
                            SuperioRead::RailsAtZero => {
                                Ok(devices.refuse_superio("its ATX rails all read 0 V"))
                            }
                        },
                        _ => Ok(Cycle::Nothing),
                    }
                }
                Bus::Pci => {
                    if devices.cpu == Device::Unknown {
                        let offset = devices.ccd_offset();
                        devices.cpu =
                            detect_cpu(&mut s, &devices.vendor, devices.cpu_id.0, offset)?;
                        devices.note_tctl_detection();
                    }
                    match &devices.cpu {
                        Device::Present(ccds) => Ok(Cycle::Samples(vec![read_cpu(&mut s, ccds)?])),
                        _ => Ok(Cycle::Nothing),
                    }
                }
                Bus::Smbus => {
                    if devices.dimms == Device::Unknown {
                        devices.dimms = detect_dimms(&mut s)?;
                    }
                    match &devices.dimms {
                        Device::Present(d) if !d.is_empty() => Ok(match read_dimms(&mut s, d)? {
                            Some(sample) => Cycle::Samples(vec![sample]),
                            None => Cycle::Contended,
                        }),
                        _ => Ok(Cycle::Nothing),
                    }
                }
            }
        });
        match outcome {
            Ok(r) => r,
            Err(Contention::TimedOut) => Ok(Cycle::TimedOut),
            Err(Contention::Failed(why)) => Err(CallError {
                code: 0,
                detail: format!("{bus:?} mutex: {why}"),
                fatal: false,
            }),
        }
    }
}

/// Numbers and sends the records of the helper.
struct Out<'a, C: Channel, K: Clock> {
    channel: &'a mut C,
    clock: &'a K,
    seq: u64,
    /// When this `Out` last sent a status (none yet): a `Resume`'s start sends its first one [`RESUME_QUIET`] later.
    last_status: Option<Instant>,
    /// R476-A1: when this `Out` last sent a record of any kind, and the last status it sent ([`LIVENESS`]).
    last_record: Option<Instant>,
    last: Option<Status>,
}

impl<'a, C: Channel, K: Clock> Out<'a, C, K> {
    fn new(channel: &'a mut C, clock: &'a K, seq: u64) -> Out<'a, C, K> {
        Out {
            channel,
            clock,
            seq,
            last_status: None,
            last_record: None,
            last: None,
        }
    }

    fn record(&mut self, body: Body) -> Result<(), String> {
        let record = Record {
            source: Source::Pawnio,
            seq: self.seq,
            qpc: self.clock.qpc(),
            body,
        };
        self.seq = self.seq.wrapping_add(1);
        self.last_record = Some(self.clock.now());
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
        self.last_status = Some(self.clock.now());
        let status = Status::new(state, reason, code, detail);
        self.last = Some(status.clone());
        self.record(Body::Status(status))
    }

    /// R476-A1: when the loop sends the state in force again if nothing else is sent ([`LIVENESS`] after the last
    /// record; none before the first).
    fn liveness_due(&self) -> Option<Instant> {
        self.last_record.and_then(|at| at.checked_add(LIVENESS))
    }

    fn failure(&mut self, f: &Failure) -> Result<(), String> {
        self.status(State::Unavailable, Some(f.reason), f.code, &f.detail)
    }

    /// Whether the supervisor's status bucket is full again: [`RESUME_QUIET`] has passed since the last status.
    fn quiet(&self) -> bool {
        let now = self.clock.now();
        self.last_status
            .and_then(|at| at.checked_add(RESUME_QUIET))
            .is_none_or(|end| now >= end)
    }
}

/// The module audit and the evidence of the loaded vendor code (production: `vendor::audit_modules` and the
/// token dump; tests: a count).
pub trait Audit {
    fn audit(&mut self) -> Result<(), Failure>;
    fn evidence(&mut self) -> String;
}

/// The loop after the vendor code is loaded and the modules are in the driver (steps 7 to 9); `first_seq` continues
/// the numbering of the records sent while loading. Returns the exit code.
pub fn run<E: Exec, L: Locks, C: Channel, K: Clock>(
    hw: &mut Hardware<E, L>,
    audit: &mut impl Audit,
    channel: &mut C,
    clock: &K,
    first_seq: u64,
) -> u8 {
    let mut out = Out::new(channel, clock, first_seq);
    let code = sample_loop(hw, audit, &mut out).unwrap_or(exit::OK);
    if let Err(f) = audit.audit() {
        let _ = out.failure(&f);
    }
    code
}

/// Detects every device (each under its bus mutex) and reports `Running`, or the failure: a fatal error, a failed
/// audit, or failed detections with nothing else left to read (item 472).
fn start<E: Exec, L: Locks, C: Channel, K: Clock>(
    hw: &mut Hardware<E, L>,
    audit: &mut impl Audit,
    out: &mut Out<'_, C, K>,
) -> Result<Result<(), u8>, String> {
    // On Resume, nothing is sent or read before two waits end: the detection reads every bus, so not in a budget
    // second that already holds a loop cycle (R16-F01); and the start's statuses come RESUME_QUIET after the loop's
    // last status, when the supervisor's status bucket is full again whatever the loop sent before the command
    // (N4-BRK-03, BC-2650). The first start waits for neither: no call and no status of this loop precedes it.
    let now = out.clock.now();
    let quiet = out
        .last_status
        .and_then(|at| at.checked_add(RESUME_QUIET))
        .map_or(Duration::ZERO, |end| end.saturating_duration_since(now));
    out.clock.sleep(hw.budget.left(now).max(quiet));
    out.status(State::Starting, None, 0, &hw.devices.detecting_detail())?;
    hw.devices.clear_failures();
    // Item 472 (R452-F6): the first non-fatal detection error of this start.
    let mut failed: Option<CallError> = None;
    for bus in Bus::ALL {
        hw.devices.forget(bus);
        // A first read under the mutex detects the device; its values are not sent before Running.
        let mut detected = hw.cycle(bus, out.clock.now());
        // DEC-118 (BC-430): a detection whose mutex wait timed out made no call; it is tried once more after
        // CONTENDED_RETRY (BC-350's rule), so that the devices line names the device whenever another tool's hold
        // ends within the retry. Still timed out, the device stays unknown (`?`) and the loop's first cycle of the
        // bus detects it. The retry's calls take their budget like any cycle's, and the loop's first cycles come
        // one period after the start, so no budget second holds two Super I/O cycles (R16-F01).
        if matches!(detected, Ok(Cycle::TimedOut)) {
            out.clock.sleep(CONTENDED_RETRY);
            detected = hw.cycle(bus, out.clock.now());
        }
        // A refused Super I/O image (`Cycle::Refused`, item 309 security review M1) is not an error of the start: the
        // device stays unknown (`io=?` on the devices line) and the loop's first Super I/O cycle detects it again.
        match detected {
            Err(e) if e.fatal => {
                out.status(
                    State::Unavailable,
                    Some(ReasonCode::NotSupported),
                    e.code,
                    &e.detail,
                )?;
                return Ok(Err(exit::FAILED));
            }
            // Item 472 (R452-F6): a module call that fails at this detection ends neither the start nor the other
            // buses (before, it ended the helper, so a bus that still failed at a Resume, or at each restart by the
            // supervisor, stopped the buses that read). It is the bus's first failed cycle: its device stays as the
            // failed cycle left it (unknown, `?`, after a failed detection), the loop's next cycle of the bus tries
            // again one period later, and a bus that keeps failing is held after MAX_FAILED_CYCLES failed cycles in
            // a row, this one included, as in the loop. The start sends no status for it (the burst, BC-2650).
            Err(e) => {
                hw.devices.fail(bus, &e.detail);
                failed.get_or_insert(e);
            }
            Ok(_) => {}
        }
    }
    if let Some(lane) = hw.intel.as_mut() {
        lane.detect();
    }
    // N3B-F06: a first IntelMSR cycle (no mutex; like the buses' first reads, its values are not sent before
    // Running) finds the MSRs that fail, so that the start names them. Without a lane, or with its device
    // absent, it makes no call. The cycle has only fatal errors (a failed affinity restore is counted in the lane
    // and named by bit 7 of the devices line's mask, N3F-F04); one stops the start as a failed bus detection does.
    if let Err(e) = hw.msr_cycle(out.clock.now(), out.clock)
        && e.fatal
    {
        out.status(
            State::Unavailable,
            Some(ReasonCode::NotSupported),
            e.code,
            &e.detail,
        )?;
        return Ok(Err(exit::FAILED));
    }
    // Item 472: a start that leaves nothing to read but buses whose detection failed ends as before, with the first
    // such error (the supervisor's backoff applies); a start without a failed detection is not judged here.
    if let Some(e) = failed
        && !hw.reads_another()
    {
        out.status(
            State::Unavailable,
            Some(ReasonCode::NotSupported),
            e.code,
            &e.detail,
        )?;
        return Ok(Err(exit::FAILED));
    }
    // R476-A1: a start that leaves nothing to read without a failed detection (every device absent: on an Intel PC
    // whose board has another Super I/O chip, the CPU and SMBus buses not served and the Super I/O not found) ends the
    // same way, with the devices line, so the supervisor retries it after its configuration wait and counts no crash.
    // Before, it sent Running and then nothing, and the supervisor killed it as hung until CrashLoop. The chip IDs
    // the Super I/O detection read go first, as a `Starting` status that the supervisor writes as their event (HRS-5:
    // the hardware report names the chip of a board Perfy does not read): with load's status the first start sends
    // four statuses, the supervisor's whole burst, and a Resume three (BC-2650).
    if !hw.reads_anything() {
        if let Some(ids) = hw.devices.chip_ids.take() {
            out.status(State::Starting, None, 0, &ids.detail())?;
        }
        out.status(
            State::Unavailable,
            Some(ReasonCode::NotSupported),
            0,
            &format!("{NOTHING_TO_READ}{}", hw.evidence()),
        )?;
        return Ok(Err(exit::FAILED));
    }
    if let Err(f) = audit.audit() {
        out.failure(&f)?;
        return Ok(Err(exit::FAILED));
    }
    // The devices line names the failed MSRs of that first cycle too (its `!<mask>`), and Running follows it: the
    // first start sends 4 statuses with load's, the supervisor's whole status burst, and a Resume 3 (N3F-F01,
    // `the_start_fits_the_supervisors_status_burst`). A status added here needs a burst check first (BC-2650).
    out.status(State::Starting, None, 0, &hw.evidence())?;
    let evidence = audit.evidence();
    out.status(State::Running, None, 0, &evidence)?;
    Ok(Ok(()))
}

fn sample_loop<E: Exec, L: Locks, C: Channel, K: Clock>(
    hw: &mut Hardware<E, L>,
    audit: &mut impl Audit,
    out: &mut Out<'_, C, K>,
) -> Result<u8, String> {
    if let Err(code) = start(hw, audit, out)? {
        return Ok(code);
    }
    let periods = [
        (Bus::Isa, SUPERIO_PERIOD),
        (Bus::Pci, CPU_PERIOD),
        (Bus::Smbus, DIMM_PERIOD),
    ];
    // The detection read every bus just now: each next cycle is one period later (R16-F01: two Super I/O cycles in
    // one budget second narrow the fuse's margin).
    let first = out.clock.now();
    let mut due: Vec<Instant> = periods.iter().map(|(_, p)| first + *p).collect();
    // The retry of a cycle whose mutex wait timed out, per bus (at most one per period).
    let mut retry: Vec<Option<Instant>> = vec![None; periods.len()];
    let mut next_audit = first + AUDIT_EVERY;
    // The IntelMSR lane's next cycle (no lane: none).
    let mut msr_due = hw.intel.is_some().then(|| first + intel_msr::MSR_PERIOD);
    // Item 452: an Unavailable status of a failed cycle is in force (the next cycle that reads sends Running), and
    // the IntelMSR lane's failed cycles in a row; each bus counts its own ([`Devices::failed_cycles`]).
    let mut unavailable = false;
    let mut msr_failed = 0u32;
    // Item 473: the lines that name the buses held since the last start, not sent yet (at most one per bus).
    let mut held_lines: VecDeque<String> = VecDeque::new();
    loop {
        if let Some(bytes) = out.channel.poll()? {
            match Command::decode(&bytes) {
                Ok(Command::Stop) => return Ok(exit::OK),
                Ok(Command::Resume) => {
                    if let Err(code) = start(hw, audit, out)? {
                        return Ok(code);
                    }
                    let now = out.clock.now();
                    for (d, (_, p)) in due.iter_mut().zip(&periods) {
                        *d = now + *p;
                    }
                    if let Some(d) = msr_due.as_mut() {
                        *d = now + intel_msr::MSR_PERIOD;
                    }
                    retry.fill(None);
                    unavailable = false;
                    msr_failed = 0;
                    // The holds ended: a line not sent yet would name a bus that is read again.
                    held_lines.clear();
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
        if now >= next_audit {
            next_audit = now + AUDIT_EVERY;
            if let Err(f) = audit.audit() {
                out.failure(&f)?;
                return Ok(exit::FAILED);
            }
        }
        let mut ran = false;
        for (i, (bus, period)) in periods.iter().enumerate() {
            let (Some(at), Some(pending)) = (due.get_mut(i), retry.get_mut(i)) else {
                continue;
            };
            let regular = now >= *at;
            if !regular && pending.is_none_or(|r| now < r) {
                continue;
            }
            let scheduled = pending.take();
            let retried = scheduled.is_some();
            // R20-F01: a retry reached late (a stalled loop) runs only while its wait still ends before the bus's
            // next cycle, as `retry_time` required when it was scheduled, and at most RETRY_LATE after its time (so
            // that a Super I/O retry and the next Super I/O cycle stay in different budget seconds); otherwise it
            // is dropped and its period reported as contended.
            if !regular
                && (now + LOCK_WAIT >= *at || scheduled.is_some_and(|r| now > r + RETRY_LATE))
            {
                send_contended(out, *bus)?;
                continue;
            }
            if regular {
                // One cycle at a time per bus: a retry not run before the bus's next cycle (a stalled loop) is
                // dropped, and its period is reported as contended.
                if retried {
                    send_contended(out, *bus)?;
                }
                *at = now + *period;
            }
            ran = true;
            match hw.cycle(*bus, now) {
                Ok(Cycle::Samples(samples)) => {
                    hw.devices.succeeded(*bus);
                    if unavailable {
                        out.status(State::Running, None, 0, "")?;
                        unavailable = false;
                    }
                    for s in samples {
                        out.record(Body::Board(Box::new(s)))?;
                    }
                }
                Ok(Cycle::Nothing) => {}
                // M1: a refused image is the Super I/O's alone: its groups without values (the collector writes
                // SOURCE_ERROR for its inputs only), no status, and the count of failed cycles unchanged, so the
                // CPU and DIMM groups keep their state and the helper is not ended by a board's monitor.
                Ok(Cycle::Refused) => send_refused(out, *bus)?,
                Ok(Cycle::TimedOut) if regular => match retry_time(out.clock.now(), *at) {
                    Some(r) => *pending = Some(r),
                    None => send_contended(out, *bus)?,
                },
                Ok(Cycle::Contended | Cycle::TimedOut) => send_contended(out, *bus)?,
                Err(e) => {
                    // Item 452: failed cycles are counted per bus. A bus held after MAX_FAILED_CYCLES of them leaves
                    // the others reading: its groups without values (its series SOURCE_ERROR), and Running, unless
                    // another bus is failing too. The status carries the devices line (the bus `none`), which the
                    // supervisor does not publish (it relays Running without a detail); the held-bus line below
                    // names the bus and the error for the broker's event (item 473). With nothing left to read the
                    // helper ends.
                    let held = !e.fatal && hw.devices.fail(*bus, &e.detail);
                    if held {
                        held_lines.push_back(held_detail(*bus, &e.detail));
                    }
                    let others = held && hw.reads_anything();
                    if others {
                        send_refused(out, *bus)?;
                    }
                    if others && !hw.devices.failing() {
                        out.status(State::Running, None, 0, &hw.evidence())?;
                        unavailable = false;
                    } else {
                        out.status(
                            State::Unavailable,
                            Some(ReasonCode::Transient),
                            e.code,
                            &e.detail,
                        )?;
                        unavailable = true;
                        if e.fatal || (held && !others) {
                            return Ok(exit::FAILED);
                        }
                    }
                }
            }
        }
        if let Some(at) = msr_due.as_mut()
            && now >= *at
        {
            *at = now + intel_msr::MSR_PERIOD;
            ran = true;
            match hw.msr_cycle(now, out.clock) {
                Ok(Cycle::Samples(samples)) => {
                    msr_failed = 0;
                    if unavailable {
                        out.status(State::Running, None, 0, "")?;
                        unavailable = false;
                    }
                    for s in samples {
                        out.record(Body::Board(Box::new(s)))?;
                    }
                }
                // No mutex: an MSR cycle is never contended or timed out.
                Ok(Cycle::Nothing | Cycle::Contended | Cycle::TimedOut | Cycle::Refused) => {}
                // A fatal error ends the helper. The cycle has no other error (N3B-F02: a failed affinity restore
                // keeps the samples and is counted in the lane); the status for one is kept as a defence.
                Err(e) => {
                    msr_failed = msr_failed.saturating_add(1);
                    out.status(
                        State::Unavailable,
                        Some(ReasonCode::Transient),
                        e.code,
                        &e.detail,
                    )?;
                    unavailable = true;
                    if e.fatal || msr_failed >= MAX_FAILED_CYCLES {
                        return Ok(exit::FAILED);
                    }
                }
            }
        }
        // Item 452 (review, m2): once a bus is held after its failed cycles, the helper ends when nothing is left to
        // read, also when the last readable bus became unreadable another way (the Super I/O's refusal hold, a CPU or
        // DIMMs found absent again). A refusal hold alone never ends it (item 309, M1).
        let any_held = Bus::ALL.into_iter().any(|b| hw.devices.held(b));
        if any_held && !hw.reads_anything() {
            out.status(
                State::Unavailable,
                Some(ReasonCode::Transient),
                0,
                "no device left to read after failed cycles",
            )?;
            return Ok(exit::FAILED);
        }
        // R476-A1: without a hold, a loop left with nothing to read (a CPU whose Tctl kept reading 0 found absent, a
        // device found absent again after an abandoned mutex) ends as a start with nothing to read does. A Super I/O
        // held after its refusals still sends its groups each period, and alone keeps the helper (item 309, M1).
        if !any_held && !hw.reads_anything() && hw.devices.superio_refusals < SUPERIO_REFUSAL_LIMIT
        {
            out.status(
                State::Unavailable,
                Some(ReasonCode::NotSupported),
                0,
                &format!("{NOTHING_TO_READ}{}", hw.evidence()),
            )?;
            return Ok(exit::FAILED);
        }
        // HRS-5: the chip IDs a detection read, as one `Running` status (the supervisor's event; no wire change).
        // It waits until the status bucket is full again (the start's statuses use all of its burst), and while a
        // failed cycle is not recovered (a `Running` status would announce the recovery).
        if !unavailable
            && hw.devices.chip_ids.is_some()
            && out.quiet()
            && let Some(ids) = hw.devices.chip_ids.take()
        {
            out.status(State::Running, None, 0, &ids.detail())?;
        }
        // Item 473 (R452-F3): each bus held after its failed cycles, named with the error of its last one in one
        // `Running` status (the supervisor's event; no wire change), under the chip IDs line's rule: once the status
        // bucket is full again and while no failed cycle is in force, so one deferred line per RESUME_QUIET at most.
        if !unavailable
            && out.quiet()
            && let Some(line) = held_lines.pop_front()
        {
            out.status(State::Running, None, 0, &line)?;
        }
        // R476-A1: LIVENESS without a record (the DIMMs alone, every 5 s; a CPU detected again while its Tctl reads 0)
        // sends the state in force again: while a failed cycle's Unavailable is in force, that status, the last one
        // sent (the lines above wait for its end); otherwise Running without a detail. The supervisor publishes and
        // writes neither again, and LIVENESS >= RESUME_QUIET keeps it within the status bucket.
        if out.liveness_due().is_none_or(|at| out.clock.now() >= at) {
            let again = match out.last.clone() {
                Some(s) if unavailable => s,
                _ => Status::new(State::Running, None, 0, ""),
            };
            out.status(again.state, again.reason, again.code, &again.detail)?;
        }
        if !ran {
            let alive = out.liveness_due();
            let next = due
                .iter()
                .chain(retry.iter().flatten())
                .chain(msr_due.iter())
                .chain(alive.iter())
                .min()
                .copied()
                .unwrap_or(now);
            out.clock
                .sleep(next.saturating_duration_since(now).min(COMMAND_POLL));
        }
    }
}

/// When to retry a cycle whose mutex wait ended at `waited` with a timeout: [`CONTENDED_RETRY`] later, and only
/// when that retry's own wait ends before the bus's next cycle at `due` (CR-R16-F01: `due` stays one period after
/// the timed-out attempt, so a retry never moves the schedule, never overruns its period and never runs at once
/// with the next cycle). The retry's calls take their budget like any cycle's.
pub fn retry_time(waited: Instant, due: Instant) -> Option<Instant> {
    let at = waited + CONTENDED_RETRY;
    (at + LOCK_WAIT < due).then_some(at)
}

/// Runs `f` once while the mutex of `bus` is held; a wait that times out (nothing ran) is tried once more
/// [`CONTENDED_RETRY`] later (DEC-118, BC-430: the module loads at start, where a timeout otherwise fails the start
/// and the broker restarts the helper after its backoff). A failed wait, or a second timeout, is returned.
pub fn with_bus_retried<L: Locks, K: Clock, R>(
    locks: &mut L,
    clock: &K,
    bus: Bus,
    f: impl FnOnce(Grant) -> R,
) -> Result<R, Contention> {
    let mut f = Some(f);
    let mut attempt = |locks: &mut L| locks.with_bus(bus, |grant| f.take().map(|f| f(grant)));
    let outcome = match attempt(locks) {
        Err(Contention::TimedOut) => {
            clock.sleep(CONTENDED_RETRY);
            attempt(locks)
        }
        other => other,
    };
    // `f` runs at most once: a granted wait takes it, and only a timed-out wait is tried again.
    outcome?.ok_or_else(|| Contention::Failed(format!("{bus:?}: the call ran already")))
}

/// Sends a `contended` sample for each group of `bus`: its period has no reading.
fn send_contended<C: Channel, K: Clock>(out: &mut Out<'_, C, K>, bus: Bus) -> Result<(), String> {
    for &g in groups(bus) {
        out.record(Body::Board(Box::new(BoardSample::contended(g))))?;
    }
    Ok(())
}

/// Sends a sample without values for each group of `bus`: its image was refused ([`Cycle::Refused`]), so its period
/// has no reading, and the collector writes SOURCE_ERROR for its inputs (not contended: no other tool held the
/// bus). The wire is unchanged.
fn send_refused<C: Channel, K: Clock>(out: &mut Out<'_, C, K>, bus: Bus) -> Result<(), String> {
    for &g in groups(bus) {
        out.record(Body::Board(Box::new(BoardSample::new(g, &[]))))?;
    }
    Ok(())
}

/// How many waits for its bus mutex (each of the locks' own wait) an executor gets before it is closed anyway.
pub const CLOSE_TRIES: u32 = 10;

/// Closes (drops) each executor while its bus mutex is held (R1-F01): a module's unload code runs in
/// `pawnio_close`, so any bus access it makes is serialised like the calls (AGENTS.md section 6). When another
/// holder keeps the mutex for [`CLOSE_TRIES`] waits, or the wait fails, the executor is closed without it: the
/// helper is ending, and keeping the handle would keep the module loaded. Returns one line per executor closed
/// without its mutex.
pub fn close_under_mutex<X, L: Locks>(executors: Vec<(Module, X)>, locks: &mut L) -> Vec<String> {
    let mut unlocked = Vec::new();
    for (module, executor) in executors {
        // A module without a bus (IntelMSR: MSR reads only) closes without a mutex.
        let Some(bus) = module.bus() else {
            drop(executor);
            continue;
        };
        let mut slot = Some(executor);
        let mut last = None;
        for _ in 0..CLOSE_TRIES {
            match locks.with_bus(bus, |_| drop(slot.take())) {
                Ok(()) => break,
                Err(c) => last = Some(c),
            }
        }
        if let Some(executor) = slot.take() {
            drop(executor);
            unlocked.push(format!(
                "{module:?} closed without the {bus:?} mutex: {last:?}"
            ));
        }
    }
    unlocked
}

/// [`close_under_mutex`] for the production executors; an executor closed without its mutex is reported on
/// standard error (the channel may be closed by then).
fn close_executors(executors: Vec<(Module, crate::pawnio::Executor)>, locks: &mut BusLocks) {
    for line in close_under_mutex(executors, locks) {
        let _ = writeln!(std::io::stderr(), "perfy-broker --helper pawnio: {line}");
    }
}

/// The production executors: one PawnIO executor per module, each with its module loaded.
pub struct ModuleExec {
    executors: Vec<(Module, crate::pawnio::Executor)>,
}

impl Exec for ModuleExec {
    fn call(&mut self, call: Call) -> Result<[u64; 3], CallError> {
        let e = call.encode();
        // Defence in depth: the encoder can only produce allow-listed functions of their module.
        if !super::pawnio_calls::allowed(e.module, e.function) {
            return Err(CallError {
                code: 0,
                detail: format!(
                    "{:?} is not an allow-listed function of {:?}",
                    e.function, e.module
                ),
                fatal: true,
            });
        }
        let Some((_, executor)) = self.executors.iter_mut().find(|(m, _)| *m == e.module) else {
            return Err(CallError {
                code: 0,
                detail: format!("no executor for {:?}", e.module),
                fatal: true,
            });
        };
        let mut output = [0u64; 3];
        let wanted = output.get_mut(..e.outputs).unwrap_or(&mut []);
        let written = executor
            .execute(e.function, &e.input, wanted)
            .map_err(|hr| CallError {
                code: hr.code(),
                detail: format!("{:?} failed: HRESULT {:#010x}", call, hr.code()),
                fatal: false,
            })?;
        if written < e.outputs {
            return Err(CallError {
                code: 0,
                detail: format!("{call:?} returned {written} of {} values", e.outputs),
                fatal: false,
            });
        }
        Ok(output)
    }
}

/// The production bus mutexes: the existing objects of the production names, opened for wait and release only.
pub struct BusLocks {
    mutexes: Vec<(Bus, perfy_win::busmutex::BusMutex)>,
    wait: Duration,
}

impl BusLocks {
    /// Opens the three production mutexes (the broker created any that were missing).
    pub fn production() -> Result<BusLocks, String> {
        let mut mutexes = Vec::new();
        for bus in Bus::ALL {
            match perfy_win::busmutex::BusMutex::open(bus.mutex_name()) {
                Ok(Some(m)) => mutexes.push((bus, m)),
                Ok(None) => return Err(format!("{} does not exist", bus.mutex_name())),
                Err(e) => return Err(format!("{}: {e}", bus.mutex_name())),
            }
        }
        Ok(BusLocks {
            mutexes,
            wait: LOCK_WAIT,
        })
    }

    /// Test names (`Local\perfy-test-...`), created by the test: only in test builds, never with a real bus.
    #[cfg(test)]
    pub fn injected(names: [(Bus, String); 3]) -> BusLocks {
        let mutexes = names
            .into_iter()
            .map(|(bus, name)| {
                let m = perfy_win::busmutex::BusMutex::open(&name)
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| panic!("{name} must exist"));
                (bus, m)
            })
            .collect();
        BusLocks {
            mutexes,
            wait: LOCK_WAIT,
        }
    }
}

impl Locks for BusLocks {
    fn with_bus<R>(&mut self, bus: Bus, f: impl FnOnce(Grant) -> R) -> Result<R, Contention> {
        let Some((_, m)) = self.mutexes.iter().find(|(b, _)| *b == bus) else {
            return Err(Contention::Failed(format!("no mutex for {bus:?}")));
        };
        match m.wait(self.wait) {
            Ok(perfy_win::busmutex::Wait::Acquired(held)) => {
                let r = f(Grant::Clean);
                drop(held);
                Ok(r)
            }
            Ok(perfy_win::busmutex::Wait::Abandoned(held)) => {
                let r = f(Grant::Abandoned);
                drop(held);
                Ok(r)
            }
            Ok(perfy_win::busmutex::Wait::TimedOut) => Err(Contention::TimedOut),
            Err(e) => Err(Contention::Failed(e.to_string())),
        }
    }
}

/// The production audit: the process's modules against System32, WinSxS, the install folder and PawnIOLib.
struct ModuleAudit {
    install_dir: String,
    lib_path: String,
    modules_seen: usize,
}

impl Audit for ModuleAudit {
    fn audit(&mut self) -> Result<(), Failure> {
        let modules =
            perfy_win::vendor::audit_modules(&self.install_dir, &[self.lib_path.as_str()])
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

/// Reads one pinned module file through a held handle: admin-only file and folders, one link, size, SHA-256.
fn read_module(dir: &str, pin: &super::pins::ModulePin) -> Result<Vec<u8>, Failure> {
    let path = format!("{dir}\\{}", pin.file);
    let refuse = |e: perfy_win::vendor::Refusal| {
        Failure::new(refusal_reason(&e), 0, format!("{}: {e}", pin.file))
    };
    let mut held = perfy_win::vendor::HeldFile::open(&path).map_err(refuse)?;
    held.check_acl().map_err(refuse)?;
    let bytes = held.read_all().map_err(refuse)?;
    if bytes.len() as u64 != pin.size || perfy_win::sha256::sha256(&bytes) != pin.sha256 {
        return Err(Failure::new(
            ReasonCode::HashNotAllowListed,
            0,
            format!("{} is not the pinned module", pin.file),
        ));
    }
    Ok(bytes)
}

/// The arguments: `pawnio --modules-dir <dir> --pawnio-dir <dir>` (the arguments after `--helper`; the broker
/// appends the configured PawnIO folder last).
pub fn parse_args(args: &[String]) -> Result<(String, String), String> {
    match args {
        [kind, f2, modules, f1, lib]
            if kind == "pawnio" && f1 == "--pawnio-dir" && f2 == "--modules-dir" =>
        {
            super::settings::check_local_dir(lib)?;
            super::settings::check_local_dir(modules)?;
            Ok((lib.clone(), modules.clone()))
        }
        _ => Err(
            "usage: perfy-broker --helper pawnio --modules-dir <modules folder> --pawnio-dir <PawnIO folder>"
                .to_owned(),
        ),
    }
}

/// Steps 2 to 6: privileges, PawnIOLib, the modules of the buses `devices` serves, the mutexes, the executors.
fn load<C: Channel, K: Clock>(
    lib_dir: &str,
    modules_dir: &str,
    install_dir: &str,
    devices: &Devices,
    out: &mut Out<'_, C, K>,
) -> Result<(ModuleExec, BusLocks, ModuleAudit), Failure> {
    perfy_win::privilege::remove_all_except(&[perfy_win::privilege::KEPT])
        .map_err(|e| Failure::new(ReasonCode::NotSupported, 0, format!("privileges: {e}")))?;
    let (lib_path, expected) = PAWNIO.lib(lib_dir);
    let module = perfy_win::vendor::load(&lib_path, &expected)
        .map_err(|e| Failure::new(refusal_reason(&e), 0, format!("{e}")))?;
    let lib = crate::pawnio::PawnIoLib::new(module)
        .map_err(|e| Failure::new(ReasonCode::NotSupported, 0, e))?;
    let mut audit = ModuleAudit {
        install_dir: install_dir.to_owned(),
        lib_path,
        modules_seen: 0,
    };
    audit.audit()?;
    let _ = out.status(
        State::Starting,
        None,
        0,
        &format!(
            "PawnIOLib loaded and audited ({} modules)",
            audit.modules_seen
        ),
    );
    let mut blobs = Vec::new();
    // Only the modules of the buses the helper uses on this CPU (`Devices::served`: AMDFamily17 on AuthenticAMD
    // families 17h-1Ah, SmbusPIIX4 on AuthenticAMD; cpu-support.md §4.2, N3B-F03, N4-BRK-02: SmbusPIIX4's
    // initialisation reads PCI 00:14.0, an xHCI controller on Intel boards); a module without a pin (IntelMSR until
    // the gate) is never read or loaded. A load failure stays fatal.
    for pin in modules_to_load(devices) {
        blobs.push((pin.module, read_module(modules_dir, pin)?));
    }
    let mut locks = BusLocks::production()
        .map_err(|e| Failure::new(ReasonCode::NotPresent, 0, format!("bus mutex: {e}")))?;
    let mut executors = Vec::new();
    for (module, blob) in blobs {
        let failure = match lib.open() {
            Err(hr) => Some(Failure::new(
                ReasonCode::NotSupported,
                hr.code(),
                format!("pawnio_open failed: HRESULT {:#010x}", hr.code()),
            )),
            Ok(mut executor) => {
                // A wait that timed out is tried once more (DEC-118, BC-430); the load runs at most once. A
                // module without a bus (IntelMSR) loads without a mutex.
                let loaded = match module.bus() {
                    Some(bus) => {
                        with_bus_retried(&mut locks, out.clock, bus, |_| executor.load(&blob))
                            .map_err(|c| format!("{bus:?} mutex: {c:?}"))
                    }
                    None => Ok(executor.load(&blob)),
                };
                // Kept also when its load failed, so that it closes under its mutex with the others (R1-F01).
                executors.push((module, executor));
                match loaded {
                    Err(why) => Some(Failure::new(ReasonCode::Contended, 0, why)),
                    Ok(Err(hr)) => Some(Failure::new(
                        ReasonCode::NotSupported,
                        hr.code(),
                        format!(
                            "pawnio_load of {module:?} failed: HRESULT {:#010x}",
                            hr.code()
                        ),
                    )),
                    Ok(Ok(())) => None,
                }
            }
        };
        if let Some(f) = failure {
            close_executors(executors, &mut locks);
            return Err(f);
        }
    }
    Ok((ModuleExec { executors }, locks, audit))
}

/// The IntelMSR lane of this CPU: on `GenuineIntel` only (its CPUID leaf 6 bits and its cores in rank order), with
/// the module's executor when `loaded` (never yet: IntelMSR has no pin). `None` on any other vendor.
pub fn intel_lane(cpu: &perfy_win::cpu::CpuIdentity, loaded: bool) -> Option<IntelLane> {
    Module::IntelMsr.serves(&cpu.vendor).then(|| {
        IntelLane::new(
            Box::new(intel_msr::ThreadPinning::new(intel_msr::Win32Affinity)),
            intel_msr::IntelConfig::read(cpu.family, cpu.model),
            loaded,
        )
    })
}

/// The SMBIOS structure type of the baseboard, and the offset of its product string number (DSP0134 type 2).
const SMBIOS_BASEBOARD: u8 = 2;
const SMBIOS_BOARD_PRODUCT: usize = 0x05;

/// The board product of an SMBIOS table (the first type 2 structure's product string, trimmed, `None` when empty or
/// absent), which chooses the Super I/O layout (item 309, ING-04). Only that string is read: the serial numbers of
/// the same structures are not, and the product is neither sent nor logged.
pub fn board_product(table: &perfy_win::smbios::Table) -> Option<String> {
    table
        .of_kind(SMBIOS_BASEBOARD)
        .next()?
        .string(SMBIOS_BOARD_PRODUCT)
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
}

/// The cause of a failed SMBIOS read, short enough for the start's first status (security review of item 309, N3):
/// `SMBIOS error 0x00000005` for a failed call, else what went wrong in one or two words.
pub fn smbios_cause(e: &perfy_win::error::Error) -> String {
    use perfy_win::error::Error;
    match e {
        Error::Os { code, .. } => format!("SMBIOS error 0x{code:08X}"),
        Error::Malformed { .. } => "SMBIOS table malformed".to_owned(),
        Error::TooLarge { needed, .. } => format!("SMBIOS table of {needed} B too large"),
        Error::Timeout { .. } => "SMBIOS read timed out".to_owned(),
        Error::OsBuildNotAllowed { .. } | Error::Unsupported { .. } => {
            "SMBIOS read not supported".to_owned()
        }
    }
}

/// The pinned modules the helper reads and loads on the CPU of `devices`: a module with a bus where the helper uses
/// that bus ([`Devices::served`], the predicate of the bus cycles: LpcIO on any vendor, AMDFamily17 on `AuthenticAMD`
/// families 17h-1Ah, SmbusPIIX4 on `AuthenticAMD`, so `[LpcIo]` on an Intel CPU; N3B-F03, N4-BRK-02), a module without
/// a bus where it serves the vendor ([`Module::serves`]). A module without a pin (IntelMSR until the gate) is never
/// among them.
pub fn modules_to_load(devices: &Devices) -> Vec<&'static super::pins::ModulePin> {
    PAWNIO
        .modules
        .iter()
        .filter(|p| match p.module.bus() {
            Some(bus) => devices.served(bus).is_ok(),
            None => p.module.serves(&devices.vendor),
        })
        .collect()
}

/// The channel of a real helper process.
struct PipeChannel(perfy_win::helper::ChildChannel);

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

/// `perfy-broker --helper pawnio ...`: returns the process exit code.
pub fn main(args: &[String]) -> u8 {
    let Ok(channel) = perfy_win::helper::ChildChannel::from_environment() else {
        eprintln!("perfy-broker --helper: started without the broker's channel");
        return exit::USAGE;
    };
    let mut channel = PipeChannel(channel);
    let clock = SystemClock;
    let mut out = Out::new(&mut channel, &clock, 0);
    let (lib_dir, modules_dir) = match parse_args(args) {
        Ok(d) => d,
        Err(e) => {
            let _ = out.status(State::Unavailable, Some(ReasonCode::NotSupported), 0, &e);
            return exit::USAGE;
        }
    };
    let Some(install_dir) = exe_dir() else {
        let _ = out.status(
            State::Unavailable,
            Some(ReasonCode::NotSupported),
            0,
            "no executable folder",
        );
        return exit::FAILED;
    };
    let cpu = perfy_win::cpu::identity();
    // One `Devices` chooses the modules to load and, in the loop, the buses to use (N4-BRK-02); its Super I/O layout
    // is set once the privileges are removed.
    let mut devices = Devices::new(&cpu.vendor, (cpu.family, cpu.model), &nct6687::COMMON);
    let (exec, locks, mut audit) =
        match load(&lib_dir, &modules_dir, &install_dir, &devices, &mut out) {
            Ok(parts) => parts,
            Err(f) => {
                let _ = out.failure(&f);
                return exit::FAILED;
            }
        };
    // ING-04: the Super I/O layout follows the board. Read after `load` removed every privilege but
    // SeChangeNotifyPrivilege (security review of item 309), so the SMBIOS parser never runs with SYSTEM's; a table
    // that cannot be read gives the common inputs (L2), and the start's first status says why (N3).
    devices.set_board(perfy_win::smbios::table());
    let seq = out.seq;
    let loaded = exec.executors.iter().any(|(m, _)| *m == Module::IntelMsr);
    let mut hw = Hardware::new(exec, locks, devices);
    if let Some(lane) = intel_lane(&cpu, loaded) {
        hw = hw.with_intel(lane);
    }
    let code = run(&mut hw, &mut audit, &mut channel, &clock, seq);
    // Each executor closes under its bus mutex (R1-F01), before PawnIOLib is freed (it lives in their `Rc`).
    let Hardware {
        exec, mut locks, ..
    } = hw;
    close_executors(exec.executors, &mut locks);
    code
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
#[path = "pawnio_helper_tests.rs"]
mod tests;
