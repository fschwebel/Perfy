//! The host's exits for a broken part (R28-F02, AGENTS.md §15): each exit is recorded with its cause in a small
//! file of the data directory, so that a cause that keeps coming back after restarts (a panic triggered by data
//! that is still there) does not make the service manager restart the collector every minute for ever. After
//! [`MAX_REPEATS`] exits for the same cause within [`WINDOW_US`], the host stays up degraded instead: the pipe
//! serves its status, with the failed part reported, until the oldest of those exits leaves the window: the host
//! then exits again ([`action`], R28b-F01), so the part is retried at a slow rate instead of never (BC-682).
//! `doctor` lists the file ([`listing`], R28b-F02).
//!
//! The file is written only by the host (the data directory's DACL admits the service and the administrators);
//! it is still read as untrusted text: bounded in size, malformed lines ignored.

use perfy_model::time::Timestamp;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The file in the data directory.
pub const FILE: &str = "host-exits.txt";
/// Exits for one cause within [`WINDOW_US`] after which the host stays up degraded.
pub const MAX_REPEATS: usize = 3;
/// One hour.
pub const WINDOW_US: i64 = 3_600_000_000;
/// Lines kept in the file.
const KEEP: usize = 32;
/// Largest file read.
const MAX_BYTES: u64 = 4096;

/// What broke.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// The runtime's supervisor thread ended.
    Runtime,
    /// More provider threads hung than allowed.
    Hung,
    /// The store's writer thread ended.
    Writer,
    /// The frame sink panicked too often and was given up (R28-F05).
    Sink,
    /// A schema step of the store's migration failed at start (R2-F05): the host cannot open its store, so it
    /// never stays up degraded for it ([`degraded`] leaves it out); `doctor` reports it while the store does
    /// not open.
    Migrate,
    /// H4-02 (BC-1052): the FZ-6 rename of `perfy.v0.db` to `perfy.db` failed at start: like [`Cause::Migrate`],
    /// the host cannot open its store, never stays up degraded for it, and `doctor` reports it while the store
    /// keeps its old name. Older builds recorded it as `migrate`.
    Rename,
}

impl Cause {
    pub fn key(self) -> &'static str {
        match self {
            Cause::Runtime => "runtime",
            Cause::Hung => "hung",
            Cause::Writer => "writer",
            Cause::Sink => "sink",
            Cause::Migrate => "migrate",
            Cause::Rename => "rename",
        }
    }

    /// The status source name of the failed part.
    pub fn part(self) -> &'static str {
        match self {
            Cause::Runtime | Cause::Hung | Cause::Sink => "host-runtime",
            Cause::Writer | Cause::Migrate | Cause::Rename => "host-store",
        }
    }
}

fn path(dir: &Path) -> PathBuf {
    dir.join(FILE)
}

/// The recorded exits: (time, cause key), oldest first; malformed lines are left out.
fn read(dir: &Path) -> Vec<(i64, String)> {
    let Ok(file) = std::fs::File::open(path(dir)) else {
        return Vec::new();
    };
    let mut text = String::new();
    if file.take(MAX_BYTES).read_to_string(&mut text).is_err() {
        return Vec::new();
    }
    text.lines()
        .filter_map(|line| {
            let (t, key) = line.split_once(' ')?;
            let t = t.parse::<i64>().ok()?;
            let ok =
                !key.is_empty() && key.len() <= 16 && key.bytes().all(|b| b.is_ascii_lowercase());
            ok.then(|| (t, key.to_owned()))
        })
        .collect()
}

/// Exits for `cause` recorded within [`WINDOW_US`] before `now`.
pub fn recent(dir: &Path, cause: Cause, now: Timestamp) -> usize {
    read(dir)
        .iter()
        .filter(|(t, key)| {
            key == cause.key() && *t <= now.micros() && now.micros().saturating_sub(*t) < WINDOW_US
        })
        .count()
}

/// Records an exit for `cause` at `now` (the last [`KEEP`] lines are kept).
pub fn record(dir: &Path, cause: Cause, now: Timestamp) -> Result<(), String> {
    let mut lines = read(dir);
    lines.push((now.micros(), cause.key().to_owned()));
    let skip = lines.len().saturating_sub(KEEP);
    let text: String = lines
        .iter()
        .skip(skip)
        .map(|(t, key)| format!("{t} {key}\n"))
        .collect();
    std::fs::write(path(dir), text).map_err(|e| format!("{FILE} not written: {e}"))
}

/// Whether the host stays up degraded for `cause` instead of exiting: [`MAX_REPEATS`] exits for it within the
/// window already.
pub fn stay_up(dir: &Path, cause: Cause, now: Timestamp) -> bool {
    recent(dir, cause, now) >= MAX_REPEATS
}

/// What the host does about a broken part (R28b-F01).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Exit (recorded), so that the service manager restarts the host.
    Exit,
    /// Stay up without the part (degraded).
    StayUp,
}

/// The action for a part found broken at `now`. A part already degraded stays so only while the window still
/// holds [`MAX_REPEATS`] exits for its cause: once the oldest leaves the hour, the host exits again, so the part
/// is tried once more (about once per [`WINDOW_US`] / [`MAX_REPEATS`]) instead of staying off for the uptime
/// (BC-682).
pub fn action(dir: &Path, cause: Cause, now: Timestamp) -> Action {
    if stay_up(dir, cause, now) {
        Action::StayUp
    } else {
        Action::Exit
    }
}

/// The part named by a cause key of the file (`host-runtime`, `host-store`), `None` for an unknown key.
pub fn part_of(key: &str) -> Option<&'static str> {
    [
        Cause::Runtime,
        Cause::Hung,
        Cause::Writer,
        Cause::Sink,
        Cause::Migrate,
        Cause::Rename,
    ]
    .into_iter()
    .find(|c| c.key() == key)
    .map(Cause::part)
}

/// The recorded exits within `window_us` before `now`, oldest first (the doctor lists them).
pub fn listing(dir: &Path, now: Timestamp, window_us: i64) -> Vec<(Timestamp, String)> {
    read(dir)
        .into_iter()
        .filter(|(t, _)| *t <= now.micros() && now.micros().saturating_sub(*t) < window_us)
        .map(|(t, key)| (Timestamp::from_micros(t), key))
        .collect()
}

/// The causes for which the host stays up degraded at `now`.
pub fn degraded(dir: &Path, now: Timestamp) -> Vec<Cause> {
    [Cause::Runtime, Cause::Hung, Cause::Writer, Cause::Sink]
        .into_iter()
        .filter(|c| stay_up(dir, *c, now))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_testkit::TestDir;

    const T: i64 = 1_790_000_000_000_000;

    #[test]
    fn the_host_stays_up_after_three_exits_for_one_cause_within_an_hour() {
        let dir = TestDir::new("exits-repeat");
        let now = Timestamp::from_micros(T);
        let mut seen = Vec::new();
        for i in 0..4i64 {
            let at = Timestamp::from_micros(T + i * 60_000_000);
            seen.push(stay_up(dir.path(), Cause::Writer, at));
            record(dir.path(), Cause::Writer, at).expect("record");
        }
        assert_eq!(
            (
                seen,
                stay_up(dir.path(), Cause::Runtime, now),
                stay_up(
                    dir.path(),
                    Cause::Writer,
                    Timestamp::from_micros(T + WINDOW_US + 200_000_000)
                ),
            ),
            (vec![false, false, false, true], false, false),
            "the fourth exit stays up; another cause, or an hour later, exits again"
        );
    }

    /// R28b-F01: a degraded part is kept off only while the hour holds three exits for its cause; once the
    /// oldest leaves it, the host exits again (and records it), and the next start stays up again.
    #[test]
    fn a_degraded_part_is_tried_again_once_the_oldest_exit_leaves_the_hour() {
        let dir = TestDir::new("exits-retry");
        for i in 0..3i64 {
            record(
                dir.path(),
                Cause::Runtime,
                Timestamp::from_micros(T + i * 60_000_000),
            )
            .expect("record");
        }
        let at = |us: i64| action(dir.path(), Cause::Runtime, Timestamp::from_micros(us));
        let during = at(T + WINDOW_US - 1);
        let after = at(T + WINDOW_US);
        record(
            dir.path(),
            Cause::Runtime,
            Timestamp::from_micros(T + WINDOW_US),
        )
        .expect("record");
        let restarted = at(T + WINDOW_US + 1);
        assert_eq!(
            (during, after, restarted),
            (Action::StayUp, Action::Exit, Action::StayUp)
        );
    }

    #[test]
    fn the_listing_names_recent_exits_and_their_parts() {
        let dir = TestDir::new("exits-listing");
        record(dir.path(), Cause::Writer, Timestamp::from_micros(T)).expect("record");
        record(dir.path(), Cause::Sink, Timestamp::from_micros(T + 10)).expect("record");
        let now = Timestamp::from_micros(T + 20);
        let listed: Vec<_> = listing(dir.path(), now, WINDOW_US)
            .into_iter()
            .map(|(t, k)| (t.micros(), part_of(&k)))
            .collect();
        assert_eq!(
            (listed, part_of("other"), degraded(dir.path(), now)),
            (
                vec![(T, Some("host-store")), (T + 10, Some("host-runtime"))],
                None,
                Vec::new()
            )
        );
    }

    #[test]
    fn a_damaged_file_counts_nothing_and_is_rewritten() {
        let dir = TestDir::new("exits-damaged");
        std::fs::write(
            dir.join(FILE),
            "garbage\n12 WRITER\n\u{0}\u{1}\n-5 writer x\n",
        )
        .expect("write");
        let now = Timestamp::from_micros(T);
        let before = recent(dir.path(), Cause::Writer, now);
        record(dir.path(), Cause::Writer, now).expect("record");
        assert_eq!((before, recent(dir.path(), Cause::Writer, now)), (0, 1));
    }
}
