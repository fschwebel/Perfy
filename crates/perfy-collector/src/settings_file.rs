//! The persisted service settings (#87, #88; DEC-183 to DEC-185): the history size, a retention change in its
//! grace, and whether recording is stopped, in `<data dir>\settings.toml`.
//!
//! - Location: the service's data folder `C:\ProgramData\Perfy\data` (only SYSTEM, Administrators and the
//!   service may create or write files there: its DACL is verified at every start, [`crate::programdata`]); the
//!   console host's `--data-dir`. The service writes the file; nobody is meant to edit it.
//! - Format: the strict TOML subset of `config.toml` (`perfy_model::toml_subset`), root keys only:
//!   `settings_version = 1`; `retention`, the choice's stable code (`perfy_model::retention::Choice`, 1 = 1 day to
//!   6 = Keep summaries and 7 = Keep everything, the code the wire and the store's events use); `recording`
//!   (`true` or `false`); with `recording = false`, `stopped_since_us`; optionally the grace of a shortening (RS-1) as `grace_kept` (the choice whose
//!   tiers stay kept) and `grace_not_before_us`; optionally the last change as `changed_at_us` and `changed_by`
//!   (the caller's SID). Times are UTC microseconds since the Unix epoch.
//! - Reading ([`load`]): the file is opened without following reparse points, refused when it is a reparse point,
//!   a folder or has a second link (`perfy_win::fsobj::open_file`), and read through that handle, at most
//!   [`MAX_BYTES`]. Unknown keys and tables, duplicate keys, a missing required key, a key without its pair, a
//!   choice code outside 1-7, and a time before 2000-01-01, after 2200-01-01 or more than [`CLOCK_SLACK_US`]
//!   after now (a grace's `grace_not_before_us`: more than [`GRACE_AHEAD_MAX_US`] after now) reject the file. No
//!   descriptor check: the folder's verified DACL is the control. A missing file gives the defaults silently; a
//!   rejected file gives the defaults (recording on, Keep summaries: RS-4) and the reason, which the caller shows
//!   in Settings, logs and stores as an event. A leftover `settings.toml.new` (a write interrupted before its
//!   rename) is removed and never read.
//! - A clock behind the file (plan review 2026-11-09 §3.2): a file refused only because the clock is more than
//!   [`CLOCK_SLACK_US`] behind its own last change (`changed_at_us`; a real-time clock reset, a dead battery) is
//!   valid as of that change and is kept, with the reason in [`Loaded::clock_behind`]: RS-4's defaults would turn
//!   a stopped recording back on. A file without a last change, or still refused as of it, is rejected as above.
//!   A change made while the clock is still behind dates its `changed_at_us` as of the file's last change
//!   ([`Loaded::valid_as_of`]), so that the file stays valid at the next start with the clock as far behind: until
//!   the clock catches up, every change stores that same time again (S6 review, I3). Accepted: the time is only
//!   informative (the store's change events carry the clock's own time), and a clock that catches up ends it.
//! - Writing ([`write`]): the settings are validated with the reading rules, written to `settings.toml.new`
//!   (created new, never through a link), flushed and synced, then renamed over `settings.toml`. A failed write
//!   leaves the previous file as it was and removes its `.new`; the caller answers the request with the error.
//!   The same settings always give the same bytes.
//!   A grace whose `grace_kept` keeps nothing more than `retention` also rejects the file.
//! - The grace (section 3.1 of the #87/#88 plan): a rejection is all or nothing, so a refused grace part never
//!   leaves the file's shorter `retention` in force without its grace: the defaults' Keep summaries keeps every
//!   tier at least as long as any choice but Keep everything; for that one, and for a grace that keeps it, the
//!   host keeps the longer choice the store recorded ([`kept_after_rejection`], 206b), so a rejected or unreadable
//!   file deletes nothing a valid one would have kept. An older service, which does not know code 7, rejects such
//!   a file and applies its own defaults (DEC-193, the downgrade residual). This module stores and validates the
//!   grace the caller gives it and never computes one: the caller (the host, step S6) computes
//!   `not_before` from its own clock (the change time plus 12 h) and the kept policy with
//!   `perfy_store::retention::grace_after_change`, never from a pipe value.
//! - [`Settings::policy`] and [`Settings::grace`] rebuild the store's `JobPolicy` and `Grace` from the stored
//!   choices through `Choice::tiers` (after a restart within a grace); [`PendingGrace::from_grace`] gives the
//!   stored form of a `Grace`.
//!
//! Nothing here panics on any file content (AGENTS.md §15).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use perfy_model::retention::Choice;
use perfy_model::time::Timestamp;
use perfy_model::toml_subset::{self, Document, Entry, Pos, Scalar, Value};
use perfy_store::jobs::JobPolicy;
use perfy_store::retention::Grace;
use std::io::Write;
use std::os::windows::fs::{FileTypeExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// The settings file in the data directory.
pub const FILE_NAME: &str = "settings.toml";
/// The file a write fills before renaming it over [`FILE_NAME`].
pub const NEW_FILE_NAME: &str = "settings.toml.new";
/// The largest accepted file.
pub const MAX_BYTES: usize = 4096;
/// The only accepted `settings_version`.
pub const SETTINGS_VERSION: i64 = 1;
/// How far after now a stored time may be: one day, so that a clock still wrong at boot (a real-time clock kept
/// in local time before the time service corrects it: up to 14 h) does not reject a valid file.
pub const CLOCK_SLACK_US: i64 = DAY_US;
/// How far after now a grace may end: the collector sets its end from its own clock, the change time plus 12 h
/// (RS-1; the pipe carries no time).
pub const GRACE_AHEAD_MAX_US: i64 = 2 * DAY_US;

const DAY_US: i64 = 86_400_000_000;
/// `FILE_FLAG_OPEN_REPARSE_POINT`: a planted link is opened (and then fails `create_new`), never followed.
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// Whether the service records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Recording {
    #[default]
    On,
    /// Stopped by the user (#88) since `since`.
    Stopped { since: Timestamp },
}

/// A shortening in its grace (RS-1): until the first daily run at or after `not_before`, the store keeps at least
/// what the choice `kept` keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingGrace {
    pub kept: Choice,
    pub not_before: Timestamp,
}

/// The last change: when, and the caller's SID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastChange {
    pub at: Timestamp,
    pub sid: String,
}

/// The persisted settings. The default (no file, or a rejected file: RS-4) is Keep summaries, no grace, recording
/// on.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Settings {
    pub retention: Choice,
    pub grace: Option<PendingGrace>,
    pub recording: Recording,
    pub last_change: Option<LastChange>,
}

/// What [`load`] did with a leftover `settings.toml.new`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Leftover {
    /// There was none.
    None,
    /// It was removed.
    Removed,
    /// It could not be removed (the next write tries again, and fails while it stays).
    NotRemoved(String),
}

/// The result of [`load`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    /// The settings in effect: the file's, or the defaults.
    pub settings: Settings,
    /// Why the file was rejected, when it was (the defaults are then in effect): for Settings, the log and an
    /// event. `None` for an accepted or a missing file.
    pub rejected: Option<String>,
    /// The file was refused at `now` only because the clock is more than [`CLOCK_SLACK_US`] behind the file's
    /// last change (`changed_at_us`), and accepted as of that change: its settings are in effect (a stop stays a
    /// stop; plan review 2026-11-09 §3.2), and this says why, for the log and the event log. It is not in the
    /// `Settings` reply, whose `error` means that the defaults are in effect (the window words it so). Writes are
    /// then validated as of [`Loaded::valid_as_of`].
    pub clock_behind: Option<String>,
    /// The leftover of an interrupted write.
    pub leftover: Leftover,
    /// After a rejected or unreadable file (206b, DEC-193): the longer choice than the defaults' that the store
    /// keeps until the settings are saved again, from the history changes recorded in the store
    /// ([`kept_after_rejection`]; the host sets it, [`load`] never does). `None` otherwise.
    pub kept_after_rejection: Option<Choice>,
}

/// The choice the store keeps after a rejected or unreadable settings file whose defaults are `defaults` (206b,
/// DEC-193): the longest of `codes` (the history choices recorded in the store,
/// `perfy_store::event::retention_codes_to_keep`) when it keeps more than `defaults`, so that a rejection deletes
/// nothing earlier than the last saved choice would have; `None` when none does. A code this build does not know is
/// left out. Choices are ordered by code: a higher code keeps every tier at least as long.
pub fn kept_after_rejection(defaults: Choice, codes: &[u8]) -> Option<Choice> {
    codes
        .iter()
        .filter_map(|&code| Choice::from_code(code))
        .max_by_key(|c| c.code())
        .filter(|c| !policy_for(defaults).keeps_at_least(&policy_for(*c)))
}

impl Loaded {
    /// The time the settings in effect are valid as of: `now`, or the file's last change when the clock is behind
    /// it ([`Loaded::clock_behind`]). A later write is validated as of the later of the two.
    pub fn valid_as_of(&self, now: Timestamp) -> Timestamp {
        match (&self.clock_behind, &self.settings.last_change) {
            (Some(_), Some(c)) => c.at.max(now),
            _ => now,
        }
    }
}

/// The store's policy of `choice`: its tiers (`Choice::tiers`) and the default batch and vacuum settings.
pub fn policy_for(choice: Choice) -> JobPolicy {
    let tiers = choice.tiers();
    JobPolicy {
        raw_days: tiers.raw_days,
        l1_days: tiers.minute_days,
        history_days: tiers.rest_days,
        ..JobPolicy::default()
    }
}

/// The choice whose tiers `policy` keeps, if one does.
pub fn choice_of(policy: &JobPolicy) -> Option<Choice> {
    Choice::all().iter().copied().find(|c| {
        let t = c.tiers();
        t.raw_days == policy.raw_days
            && t.minute_days == policy.l1_days
            && t.rest_days == policy.history_days
    })
}

impl PendingGrace {
    /// The store's grace.
    pub fn to_grace(self) -> Grace {
        Grace {
            kept: policy_for(self.kept),
            not_before: self.not_before,
        }
    }

    /// The stored form of `grace`: `None` when what it keeps is not the tiers of a choice (never the case for a
    /// grace built from choices: their tiers are ordered, so the longer of two is one of them).
    pub fn from_grace(grace: &Grace) -> Option<PendingGrace> {
        Some(PendingGrace {
            kept: choice_of(&grace.kept)?,
            not_before: grace.not_before,
        })
    }
}

impl Settings {
    /// The store's policy of the chosen history size.
    pub fn policy(&self) -> JobPolicy {
        policy_for(self.retention)
    }

    /// The store's grace, if a shortening waits.
    pub fn grace(&self) -> Option<Grace> {
        self.grace.map(PendingGrace::to_grace)
    }

    /// Whether recording is on.
    pub fn is_recording(&self) -> bool {
        self.recording == Recording::On
    }
}

/// The settings file of `data_dir`.
pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE_NAME)
}

/// Loads the settings of `data_dir` at start: removes a leftover `.new`, then reads the file; a missing file
/// gives the defaults, a rejected one the defaults and the reason. A file refused only because the clock is more
/// than a day behind its last change is kept ([`Loaded::clock_behind`]).
pub fn load(data_dir: &Path, now: Timestamp) -> Loaded {
    let leftover = remove_leftover(data_dir);
    let shown = path(data_dir);
    let shown = shown.display();
    let (settings, rejected, clock_behind) = match read_bytes(data_dir) {
        Ok(None) => (Settings::default(), None, None),
        Err(e) => (Settings::default(), Some(e), None),
        Ok(Some(bytes)) => match parse(&bytes, now) {
            Ok(s) => (s, None, None),
            Err(e) => match as_of_last_change(&bytes, now) {
                Some((s, changed)) => {
                    let note = format!(
                        "{shown}: the clock ({}) is more than a day behind the last change of the settings ({}); \
                         the stored settings stay in effect: check the system clock ({e})",
                        crate::format::utc(now),
                        crate::format::utc(changed)
                    );
                    (s, None, Some(note))
                }
                None => (Settings::default(), Some(format!("{shown}: {e}")), None),
            },
        },
    };
    Loaded {
        settings: listed(settings),
        rejected,
        clock_behind,
        leftover,
        kept_after_rejection: None,
    }
}

/// The settings with a listed choice in force (DEC-198): the retired 2 years becomes 1 year + summaries forever, which keeps
/// every tier at least as long, so it deletes nothing; a grace that keeps no more than that ends with it. The file
/// keeps its code until the next change is written.
pub fn listed(mut settings: Settings) -> Settings {
    let mapped = settings.retention.listed_equivalent();
    if mapped != settings.retention {
        settings.retention = mapped;
        if settings
            .grace
            .is_some_and(|g| policy_for(mapped).keeps_at_least(&policy_for(g.kept)))
        {
            settings.grace = None;
        }
    }
    settings
}

/// The settings of `bytes` as of their own last change, when that change is more than [`CLOCK_SLACK_US`] after
/// `now` (the clock is behind the time the service wrote the file) and the file is valid as of it; `None`
/// otherwise. A file without a last change, or one still refused as of it, is not kept.
fn as_of_last_change(bytes: &[u8], now: Timestamp) -> Option<(Settings, Timestamp)> {
    let latest = perfy_store::query::QUERY_MAX;
    let changed = parse(bytes, latest).ok()?.last_change?.at;
    if changed.micros() <= now.micros().saturating_add(CLOCK_SLACK_US) {
        return None;
    }
    parse(bytes, changed).ok().map(|s| (s, changed))
}

/// The bytes of the settings file of `data_dir`, read through a handle that follows no link, at most
/// [`MAX_BYTES`]: `Ok(None)` when it does not exist.
fn read_bytes(data_dir: &Path) -> Result<Option<Vec<u8>>, String> {
    let path = path(data_dir);
    let shown = path.display();
    let text = path
        .to_str()
        .ok_or_else(|| format!("{shown}: the path is not valid Unicode"))?;
    let Some(mut file) =
        perfy_win::fsobj::open_file(text).map_err(|e| format!("{shown}: refused: {e}"))?
    else {
        return Ok(None);
    };
    file.read_limited(MAX_BYTES)
        .map_err(|e| format!("{shown}: cannot be read: {e}"))?
        .ok_or_else(|| format!("{shown}: larger than {MAX_BYTES} bytes"))
        .map(Some)
}

/// Parses and validates the content of a settings file read at `now`.
pub fn parse(bytes: &[u8], now: Timestamp) -> Result<Settings, String> {
    if bytes.len() > MAX_BYTES {
        return Err(format!("larger than {MAX_BYTES} bytes"));
    }
    let doc = toml_subset::parse_bytes(bytes).map_err(|e| e.to_string())?;
    if let Some(table) = doc.tables.first() {
        return Err(format!("{}: unknown table [{}]", table.pos, table.name));
    }
    let mut found = Found::default();
    for entry in &doc.root {
        found.take(entry, now)?;
    }
    found.finish()
}

/// The validated values found so far, with the position of each key.
#[derive(Default)]
struct Found {
    version: Option<Pos>,
    retention: Option<Choice>,
    recording: Option<(bool, Pos)>,
    stopped_since: Option<(Timestamp, Pos)>,
    grace_kept: Option<(Choice, Pos)>,
    grace_not_before: Option<(Timestamp, Pos)>,
    changed_at: Option<(Timestamp, Pos)>,
    changed_by: Option<(String, Pos)>,
}

fn integer(entry: &Entry) -> Result<i64, String> {
    match &entry.value {
        Value::Scalar(Scalar::Integer(i)) => Ok(*i),
        other => Err(format!(
            "{}: `{}` must be an integer, not a {}",
            entry.pos,
            entry.key,
            other.type_name()
        )),
    }
}

fn choice(entry: &Entry) -> Result<Choice, String> {
    let code = integer(entry)?;
    u8::try_from(code)
        .ok()
        .and_then(Choice::from_code)
        .ok_or_else(|| {
            format!(
                "{}: `{}` must be a choice code from 1 to {}, not {code}",
                entry.pos,
                entry.key,
                Choice::all().last().map_or(0, |c| c.code())
            )
        })
}

/// A time between 2000-01-01 and 2200-01-01 and at most `ahead` microseconds after `now`.
fn time(entry: &Entry, now: Timestamp, ahead: i64) -> Result<Timestamp, String> {
    let us = integer(entry)?;
    let lowest = perfy_store::query::QUERY_MIN.micros();
    let highest = perfy_store::query::QUERY_MAX.micros();
    if !(lowest..=highest).contains(&us) {
        return Err(format!(
            "{}: `{}` must be a time between 2000-01-01 and 2200-01-01 (UTC microseconds), not {us}",
            entry.pos, entry.key
        ));
    }
    let latest = now.micros().saturating_add(ahead);
    if us > latest {
        return Err(format!(
            "{}: `{}` is {} s after the current time (at most {} s are accepted)",
            entry.pos,
            entry.key,
            us.saturating_sub(now.micros()) / 1_000_000,
            ahead / 1_000_000
        ));
    }
    Ok(Timestamp::from_micros(us))
}

impl Found {
    fn take(&mut self, entry: &Entry, now: Timestamp) -> Result<(), String> {
        let pos = entry.pos;
        match entry.key.as_str() {
            "settings_version" => {
                let v = integer(entry)?;
                if v != SETTINGS_VERSION {
                    return Err(format!(
                        "{pos}: `settings_version` must be {SETTINGS_VERSION}, not {v}"
                    ));
                }
                self.version = Some(pos);
            }
            "retention" => self.retention = Some(choice(entry)?),
            "recording" => match &entry.value {
                Value::Scalar(Scalar::Boolean(b)) => self.recording = Some((*b, pos)),
                other => {
                    return Err(format!(
                        "{pos}: `recording` must be true or false, not a {}",
                        other.type_name()
                    ));
                }
            },
            "stopped_since_us" => {
                self.stopped_since = Some((time(entry, now, CLOCK_SLACK_US)?, pos));
            }
            "grace_kept" => self.grace_kept = Some((choice(entry)?, pos)),
            "grace_not_before_us" => {
                self.grace_not_before = Some((time(entry, now, GRACE_AHEAD_MAX_US)?, pos));
            }
            "changed_at_us" => self.changed_at = Some((time(entry, now, CLOCK_SLACK_US)?, pos)),
            "changed_by" => match &entry.value {
                Value::Scalar(Scalar::String(s)) if perfy_win::token::is_sid_text(s) => {
                    self.changed_by = Some((s.clone(), pos));
                }
                _ => {
                    return Err(format!(
                        "{pos}: `changed_by` must be a SID string (S-1-...)"
                    ));
                }
            },
            other => return Err(format!("{pos}: unknown key `{other}`")),
        }
        Ok(())
    }

    fn finish(self) -> Result<Settings, String> {
        let missing = |key: &str| format!("`{key}` is missing");
        let alone = |pos: Pos, key: &str, pair: &str| format!("{pos}: `{key}` without `{pair}`");
        self.version.ok_or_else(|| missing("settings_version"))?;
        let retention = self.retention.ok_or_else(|| missing("retention"))?;
        let (on, at) = self.recording.ok_or_else(|| missing("recording"))?;
        let recording = match (on, self.stopped_since) {
            (true, None) => Recording::On,
            (true, Some((_, pos))) => {
                return Err(format!(
                    "{pos}: `stopped_since_us` while `recording` is true"
                ));
            }
            (false, Some((since, _))) => Recording::Stopped { since },
            (false, None) => return Err(alone(at, "recording = false", "stopped_since_us")),
        };
        let grace = match (self.grace_kept, self.grace_not_before) {
            (None, None) => None,
            // A grace only ever keeps more than the choice (`grace_after_change` gives none otherwise); one that
            // does not is not a state the service writes.
            (Some((kept, pos)), Some(_))
                if policy_for(retention).keeps_at_least(&policy_for(kept)) =>
            {
                return Err(format!(
                    "{pos}: `grace_kept` keeps nothing more than `retention`"
                ));
            }
            (Some((kept, _)), Some((not_before, _))) => Some(PendingGrace { kept, not_before }),
            (Some((_, pos)), None) => return Err(alone(pos, "grace_kept", "grace_not_before_us")),
            (None, Some((_, pos))) => return Err(alone(pos, "grace_not_before_us", "grace_kept")),
        };
        let last_change = match (self.changed_at, self.changed_by) {
            (None, None) => None,
            (Some((at, _)), Some((sid, _))) => Some(LastChange { at, sid }),
            (Some((_, pos)), None) => return Err(alone(pos, "changed_at_us", "changed_by")),
            (None, Some((_, pos))) => return Err(alone(pos, "changed_by", "changed_at_us")),
        };
        Ok(Settings {
            retention,
            grace,
            recording,
            last_change,
        })
    }
}

fn entry(key: &str, value: Scalar) -> Entry {
    Entry {
        key: key.to_owned(),
        value: Value::Scalar(value),
        pos: Pos::default(),
    }
}

fn code(choice: Choice) -> Scalar {
    Scalar::Integer(i64::from(choice.code()))
}

/// The file's text for `settings`, validated with the reading rules at `now`, so that a written file is always
/// read back.
pub fn to_toml(settings: &Settings, now: Timestamp) -> Result<String, String> {
    let mut root = vec![
        entry("settings_version", Scalar::Integer(SETTINGS_VERSION)),
        entry("retention", code(settings.retention)),
        entry("recording", Scalar::Boolean(settings.is_recording())),
    ];
    if let Recording::Stopped { since } = settings.recording {
        root.push(entry("stopped_since_us", Scalar::Integer(since.micros())));
    }
    if let Some(g) = &settings.grace {
        root.push(entry("grace_kept", code(g.kept)));
        root.push(entry(
            "grace_not_before_us",
            Scalar::Integer(g.not_before.micros()),
        ));
    }
    if let Some(c) = &settings.last_change {
        root.push(entry("changed_at_us", Scalar::Integer(c.at.micros())));
        root.push(entry("changed_by", Scalar::String(c.sid.clone())));
    }
    let body = Document {
        root,
        tables: Vec::new(),
    }
    .to_toml()
    .map_err(|e| e.to_string())?;
    let text = format!(
        "# Perfy service settings, written by the service (architecture.md section 4). Do not edit.\n\
         # retention and grace_kept: 1 = 1 day, 2 = 1 week, 3 = 1 month, 4 = 1 year, 5 = 2 years,\n\
         # 6 = Keep summaries, 7 = Keep everything.\n\
         # Times: UTC microseconds since 1970-01-01.\n\
         {body}"
    );
    match parse(text.as_bytes(), now) {
        Ok(back) if back == *settings => Ok(text),
        Ok(_) => Err("the settings do not read back unchanged".to_owned()),
        Err(e) => Err(format!("the settings are not valid: {e}")),
    }
}

/// Removes `settings.toml.new` of `data_dir` (a file, a link of either kind, or an empty folder), never what a
/// link points to.
fn remove_leftover(data_dir: &Path) -> Leftover {
    let new = data_dir.join(NEW_FILE_NAME);
    let kind = match std::fs::symlink_metadata(&new) {
        Ok(meta) => meta.file_type(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Leftover::None,
        Err(e) => return Leftover::NotRemoved(format!("{}: {e}", new.display())),
    };
    let removed = if kind.is_dir() || kind.is_symlink_dir() {
        std::fs::remove_dir(&new)
    } else {
        std::fs::remove_file(&new)
    };
    match removed {
        Ok(()) => Leftover::Removed,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Leftover::None,
        Err(e) => Leftover::NotRemoved(format!("{}: cannot be removed: {e}", new.display())),
    }
}

/// Creates `path` (never an existing name, never through a link) with `bytes`, flushed and synced.
fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    file.write_all(bytes)?;
    file.flush()?;
    file.sync_all()
}

/// Writes `settings` to the settings file of `data_dir` at `now`: validated, written to `settings.toml.new`,
/// synced, renamed over `settings.toml`. On failure the previous file stays as it was.
pub fn write(data_dir: &Path, settings: &Settings, now: Timestamp) -> Result<(), String> {
    let text = to_toml(settings, now)?;
    let target = path(data_dir);
    let new = data_dir.join(NEW_FILE_NAME);
    if let Leftover::NotRemoved(e) = remove_leftover(data_dir) {
        return Err(e);
    }
    if let Err(e) = write_new(&new, text.as_bytes()) {
        // Created and partly written, or not created at all: either way nothing of it may stay.
        let _ = remove_leftover(data_dir);
        return Err(format!("{}: cannot be written: {e}", new.display()));
    }
    if let Err(e) = std::fs::rename(&new, &target) {
        let _ = remove_leftover(data_dir);
        return Err(format!("{}: cannot be replaced: {e}", target.display()));
    }
    Ok(())
}

#[cfg(test)]
#[path = "settings_file_tests.rs"]
mod tests;
