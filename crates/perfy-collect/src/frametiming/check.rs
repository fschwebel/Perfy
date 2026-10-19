//! The target check (SG4-F02, TM-63, TM-81): a frame target is the process instance (PID, CreateTime) the
//! classifier named in the agent's session. The supervisor checks that instance against a fresh class-5 process
//! snapshot immediately before each PresentMon start, and again before it hands rows to the provider, so that a
//! PID reused by another process (of session 0, of another session, or of the same session) is never traced
//! under the target's name:
//!
//! - the snapshot has a process with the target's PID and the same CreateTime (a reused PID has another one);
//! - that process is in the target's session, which is not session 0, and is not a system process of the
//!   session ([`SESSION_SYSTEM_IMAGES`]): the same rule as the collector's sink (M8.19).
//!
//! A target that fails the check is gone for good (its (PID, CreateTime) never comes back); the supervisor stops
//! its child and drops the rows it read since the previous check, since PresentMon filters by PID only.
//!
//! One snapshot per tick (sensors.md §4.2; docs/dev/overhead.md §5): the process provider takes a class-5
//! snapshot every tick anyway, before the frame provider's turn in the same fast-lane tick. While a capture runs it
//! names its target's PID ([`watch`]); the provider records what its snapshot showed for that PID, with the QPC
//! time read just before the snapshot call ([`record`], a [`Sighting`]). [`SnapshotCheck`] confirms the rows read
//! before that time on that sighting when it is newer than the previous handover, and takes a snapshot of its own
//! otherwise (no process provider, a failed or late sample); rows read after the sighting wait for the next
//! handover. Every handed-over row is thus still confirmed by a snapshot taken after it was read.
//!
//! The sighting API is crate-private, and a [`Sighting`] is built only by [`sight`] from a snapshot (R15-F01: a
//! sighting stands in for a snapshot of the check's own, so no code outside this crate may make one up):
//!
//! ```compile_fail,E0603
//! let _ = perfy_collect::frametiming::check::record;
//! ```

use super::supervisor::Target;
use perfy_win::nt::{ProcessReader, ProcessSnapshot};
use std::sync::{Mutex, PoisonError};

/// Processes that run in every interactive session under system accounts (DWM-n, UMFD-n, SYSTEM): never a
/// foreground or a frame target, whatever an agent reports (M8.19). The collector cannot read process owners (it
/// never opens user processes, sensors.md §4.2), so these are named; their image names come from the
/// collector's own process snapshot, not from the agent.
pub const SESSION_SYSTEM_IMAGES: [&str; 6] = [
    "dwm.exe",
    "csrss.exe",
    "winlogon.exe",
    "fontdrvhost.exe",
    "LogonUI.exe",
    "consent.exe",
];

/// Whether `image` is one of [`SESSION_SYSTEM_IMAGES`] (ASCII case-insensitive, as the kernel's names are).
pub fn is_session_system_image(image: &str) -> bool {
    SESSION_SYSTEM_IMAGES
        .iter()
        .any(|s| s.eq_ignore_ascii_case(image))
}

/// Why a target failed the check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckError {
    /// The target's (PID, CreateTime) is not in the snapshot, or its process breaks the session rule: the
    /// target is gone for good.
    Gone(String),
    /// The snapshot could not be taken: nothing is confirmed this time.
    Unavailable(String),
}

impl std::fmt::Display for CheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CheckError::Gone(why) => write!(f, "the frame target is gone: {why}"),
            CheckError::Unavailable(why) => write!(f, "the process snapshot failed: {why}"),
        }
    }
}

/// What a snapshot shows for the target's PID: its CreateTime, session and image name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen<'a> {
    pub create_time: i64,
    pub session: u32,
    pub image: &'a str,
}

/// The rule, on what a snapshot shows for the target's PID (`None`: no process has it).
pub fn check_seen(target: &Target, seen: Option<Seen<'_>>) -> Result<(), CheckError> {
    let Some(s) = seen else {
        return Err(CheckError::Gone(format!(
            "no process has PID {}",
            target.pid
        )));
    };
    if s.create_time != target.create_time {
        return Err(CheckError::Gone(format!(
            "PID {} now belongs to another process ({} in session {})",
            target.pid, s.image, s.session
        )));
    }
    if target.session == 0 || s.session != target.session {
        return Err(CheckError::Gone(format!(
            "{} is in session {}, the target's session is {}",
            s.image, s.session, target.session
        )));
    }
    if is_session_system_image(s.image) {
        return Err(CheckError::Gone(format!(
            "{} is a system process of the session",
            s.image
        )));
    }
    Ok(())
}

/// Checks a target against the current processes.
pub trait TargetCheck: Send {
    fn check(&mut self, target: &Target) -> Result<(), CheckError>;

    /// Confirms `target` on a snapshot whose QPC time is at least `since` (the previous handover) and returns
    /// that time: the rows read before it are confirmed. The default takes a snapshot now.
    fn confirm(&mut self, target: &Target, since: u64) -> Result<u64, CheckError> {
        let _ = since;
        let before = perfy_win::clock::qpc_now();
        self.check(target).map(|()| before)
    }
}

/// What a snapshot showed for a watched PID: the process with that PID (CreateTime, session, image name), if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Sighting {
    pid: u32,
    /// QPC time read just before the snapshot call: every row read before it was read before the snapshot.
    qpc: u64,
    seen: Option<(i64, u32, String)>,
}

/// The PID the capture needs sighted and the latest sighting of it (process-wide: one capture per collector).
struct Sightings {
    watch: Option<u32>,
    last: Option<Sighting>,
}

static SIGHTINGS: Mutex<Sightings> = Mutex::new(Sightings {
    watch: None,
    last: None,
});

fn with_sightings<T>(f: impl FnOnce(&mut Sightings) -> T) -> T {
    f(&mut SIGHTINGS.lock().unwrap_or_else(PoisonError::into_inner))
}

/// Names the PID whose sightings the capture uses (`None`: no capture); every earlier sighting is forgotten,
/// also of the same PID (a new child may be for a new process that reuses it).
pub(crate) fn watch(pid: Option<u32>) {
    with_sightings(|s| {
        s.watch = pid;
        s.last = None;
    });
}

/// Stops watching `pid` (a stopped capture), unless another PID is watched by now.
pub(crate) fn unwatch(pid: u32) {
    with_sightings(|s| {
        if s.watch == Some(pid) {
            s.watch = None;
            s.last = None;
        }
    });
}

/// The watched PID, for the process provider.
pub(crate) fn watched() -> Option<u32> {
    with_sightings(|s| s.watch)
}

/// Records a sighting from the process provider's snapshot (kept only for the watched PID; one dated after now
/// is dropped, since it would confirm rows not yet read).
pub(crate) fn record(sighting: Sighting) {
    if sighting.qpc > perfy_win::clock::qpc_now() {
        return;
    }
    with_sightings(|s| {
        if s.watch == Some(sighting.pid) {
            s.last = Some(sighting);
        }
    });
}

/// The latest sighting of `pid` taken at or after `since`.
pub(crate) fn sighting(pid: u32, since: u64) -> Option<Sighting> {
    with_sightings(|s| {
        s.last
            .as_ref()
            .filter(|l| l.pid == pid && l.qpc >= since)
            .cloned()
    })
}

/// What `snap` shows for `pid`, as a [`Sighting`] at `qpc` (the time read before the snapshot call).
pub(crate) fn sight(
    snap: &ProcessSnapshot<'_>,
    pid: u32,
    qpc: u64,
) -> Result<Sighting, CheckError> {
    for view in snap.iter() {
        let p = view.map_err(|e| CheckError::Unavailable(e.to_string()))?;
        if p.info.pid == u64::from(pid) {
            return Ok(Sighting {
                pid,
                qpc,
                seen: Some((p.info.create_time, p.info.session_id, p.image_name())),
            });
        }
    }
    Ok(Sighting {
        pid,
        qpc,
        seen: None,
    })
}

/// The rule on a sighting of the target's PID.
pub(crate) fn check_sighting(target: &Target, s: &Sighting) -> Result<(), CheckError> {
    check_seen(
        target,
        s.seen.as_ref().map(|(create_time, session, image)| Seen {
            create_time: *create_time,
            session: *session,
            image,
        }),
    )
}

/// The production check: a class-5 snapshot (`NtQuerySystemInformation`, no process is opened) through a reader
/// that keeps its buffer.
pub struct SnapshotCheck {
    reader: ProcessReader,
}

impl SnapshotCheck {
    pub fn new() -> Result<SnapshotCheck, perfy_win::Error> {
        Ok(SnapshotCheck {
            reader: ProcessReader::new()?,
        })
    }
}

impl SnapshotCheck {
    /// A snapshot of its own: the target's sighting at the QPC time read before the call.
    fn own(&mut self, target: &Target) -> Result<Sighting, CheckError> {
        let qpc = perfy_win::clock::qpc_now();
        let snap = self
            .reader
            .snapshot()
            .map_err(|e| CheckError::Unavailable(e.to_string()))?;
        sight(&snap, target.pid, qpc)
    }
}

impl TargetCheck for SnapshotCheck {
    fn check(&mut self, target: &Target) -> Result<(), CheckError> {
        check_sighting(target, &self.own(target)?)
    }

    /// The process provider's sighting of this tick when there is one ([`sighting`]), else a snapshot now.
    fn confirm(&mut self, target: &Target, since: u64) -> Result<u64, CheckError> {
        let s = match sighting(target.pid, since) {
            Some(s) => s,
            None => self.own(target)?,
        };
        check_sighting(target, &s).map(|()| s.qpc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: Target = Target {
        pid: 4242,
        create_time: 77,
        session: 1,
    };

    fn seen(create_time: i64, session: u32, image: &str) -> Option<Seen<'_>> {
        Some(Seen {
            create_time,
            session,
            image,
        })
    }

    #[test]
    fn the_same_instance_in_the_targets_session_passes() {
        assert_eq!(check_seen(&T, seen(77, 1, "Game.exe")), Ok(()));
    }

    #[test]
    fn a_reused_pid_fails_in_session_0_another_session_and_the_same_session() {
        for (session, image) in [(0, "svchost.exe"), (2, "Game.exe"), (1, "notepad.exe")] {
            assert!(
                matches!(
                    check_seen(&T, seen(78, session, image)),
                    Err(CheckError::Gone(_))
                ),
                "session {session}"
            );
        }
    }

    #[test]
    fn a_missing_pid_fails() {
        assert!(matches!(check_seen(&T, None), Err(CheckError::Gone(_))));
    }

    #[test]
    fn the_session_rule_is_checked_again() {
        assert!(matches!(
            check_seen(&T, seen(77, 2, "Game.exe")),
            Err(CheckError::Gone(_))
        ));
        let session_0 = Target { session: 0, ..T };
        assert!(matches!(
            check_seen(&session_0, seen(77, 0, "Game.exe")),
            Err(CheckError::Gone(_))
        ));
        for image in SESSION_SYSTEM_IMAGES {
            assert!(
                matches!(
                    check_seen(&T, seen(77, 1, &image.to_ascii_uppercase())),
                    Err(CheckError::Gone(_))
                ),
                "{image}"
            );
        }
    }

    /// The sightings are process-wide; the tests that use them run in one function (nextest gives each test
    /// its own process, so no other test sees them).
    #[test]
    fn os_a_sighting_since_the_previous_handover_confirms_without_a_snapshot_of_its_own() {
        let mut check = SnapshotCheck::new().expect("reader");
        // PID 4242 with CreateTime 77 does not run: only the sighting can confirm it.
        watch(Some(T.pid));
        record(Sighting {
            pid: T.pid,
            qpc: 1_000,
            seen: Some((77, 1, "Game.exe".to_owned())),
        });
        assert_eq!(check.confirm(&T, 900), Ok(1_000), "the sighting's time");
        assert_eq!(check.confirm(&T, 1_000), Ok(1_000));
        // Older than the previous handover: a snapshot of its own, which does not hold the target.
        assert!(matches!(check.confirm(&T, 1_001), Err(CheckError::Gone(_))));
        // A sighting of the PID with another CreateTime, or none, is a gone target.
        for seen in [Some((78, 1, "Game.exe".to_owned())), None] {
            record(Sighting {
                pid: T.pid,
                qpc: 2_000,
                seen,
            });
            assert!(matches!(check.confirm(&T, 1_500), Err(CheckError::Gone(_))));
        }
        // A sighting dated after now is not recorded.
        record(Sighting {
            pid: T.pid,
            qpc: u64::MAX,
            seen: Some((77, 1, "Game.exe".to_owned())),
        });
        assert_eq!(
            sighting(T.pid, 2_001),
            None,
            "a sighting from the future confirms nothing"
        );
        // Watching again, also the same PID (a new child, maybe for a new process that reuses it), forgets it.
        watch(Some(T.pid));
        assert_eq!(sighting(T.pid, 0), None);
        // Only the watched PID is recorded, and unwatching forgets it.
        record(Sighting {
            pid: T.pid + 1,
            qpc: 3_000,
            seen: Some((77, 1, "Game.exe".to_owned())),
        });
        assert_eq!(sighting(T.pid + 1, 0), None);
        unwatch(T.pid);
        assert_eq!(watched(), None);
        assert_eq!(sighting(T.pid, 0), None);
        // The process provider records the watched PID from its own snapshot, with the time before the call.
        let me = std::process::id();
        watch(Some(me));
        let mut provider = crate::providers::process::ProcessProvider::new().expect("provider");
        let before = perfy_win::clock::qpc_now();
        let ctx = crate::provider::TickCtx {
            tick: perfy_model::time::Timestamp::from_secs(1),
            qpc: perfy_model::time::QpcInstant(before),
            qpc_frequency: perfy_win::clock::qpc_frequency(),
        };
        let mut out = crate::provider::FrameWriter::new();
        crate::provider::Provider::sample(&mut provider, &ctx, &mut out).expect("sample");
        let s = sighting(me, before).expect("the provider's sighting");
        let created = perfy_win::selfproc::creation_time(perfy_win::selfproc::current())
            .expect("own creation time");
        assert_eq!(s.seen.map(|(c, _, _)| c), Some(created));
        assert!(s.qpc >= before && s.qpc <= perfy_win::clock::qpc_now());
        unwatch(me);
    }

    #[test]
    fn os_the_snapshot_check_finds_this_process_and_refuses_another_create_time() {
        let own = perfy_win::nt::processes()
            .expect("snapshot")
            .into_iter()
            .find(|p| p.info.pid == u64::from(std::process::id()))
            .expect("this process");
        let me = Target {
            pid: std::process::id(),
            create_time: own.info.create_time,
            session: own.info.session_id,
        };
        let mut check = SnapshotCheck::new().expect("reader");
        if me.session != 0 {
            assert_eq!(check.check(&me), Ok(()));
        }
        let reused = Target {
            create_time: me.create_time + 1,
            ..me
        };
        assert!(matches!(check.check(&reused), Err(CheckError::Gone(_))));
        // PID 4 is the System process, in session 0.
        let system = Target {
            pid: 4,
            create_time: own.info.create_time,
            session: me.session,
        };
        assert!(matches!(check.check(&system), Err(CheckError::Gone(_))));
    }
}
