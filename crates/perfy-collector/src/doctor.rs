//! `perfy-collector doctor --data-dir <dir>` (docs/dev/testing.md section 17, M2): one report of the sources
//! (each native provider factory run here, without elevation), the store's health (`PRAGMA quick_check`, the
//! schema check of the read-only open, storage efficiency), the last inventory snapshot, the collector's
//! self-cost over the last hour, and the gaps and store events of the last 24 hours. The command also reports
//! whether the PawnIO device is exposed to the user who runs it (TM-59, SG5-01; DEC-105 Q2): the check is
//! injected into [`run`], so tests never open the real device; `main` passes `perfy_win::exposure::check` of
//! `PAWNIO_DEVICE` (one open for read and write, closed at once, no I/O control; a refused open is harmless).
//! An account that the device's DACL (`D:P(A;;GA;;;SY)(A;;GA;;;BA)`) admits, SYSTEM or a token with the
//! Administrators group enabled (`perfy_win::token::is_privileged`, the rule the window and `perfy-probe` use
//! too, BC-2401), is not checked (SG5-F08): its open would read "exposed" whatever the device's rights are, so the
//! line says "not checked" ([`own_account`], [`pawnio_check`]). An account whose token cannot be read is checked
//! as before, and the line says that it was not classified.
//!
//! The report is gathered into a [`Report`] and rendered separately, so the golden test renders a fixture
//! with its volatile values (file sizes, efficiency) redacted. [`problems`] lists what is wrong: a source
//! unavailable for a reason other than absent or unsupported hardware, a store that fails to open or its
//! quick check, stored inventory or event rows that the reads refuse (items 330, 519: one line per table, counted by a
//! read of every row), inventory sources that failed, PATH directories writable by non-administrators (D8), a
//! self-cost above the V5 budget, disk-full or quarantine events, a PawnIO device that opens for this account or
//! whose check failed, a schema migration that failed at a host's start while the store still does not open
//! (R2-F05, code `store-migrate-failed`). The command exits with 1 when there is any.

use crate::format::{self, Table};
use perfy_collect::provider::{Factory, ProviderError};
use perfy_collect::providers::gpu::AdapterRow;
use perfy_model::inventory::Snapshot;
use perfy_model::sanitize::{self, Redaction};
use perfy_model::status::ReasonCode;
use perfy_model::time::Timestamp;
use perfy_store::event::{Event, GapPart};
use perfy_store::view::StoreView;
use perfy_win::exposure::Exposure;
use std::path::Path;

/// V5 budget: mean CPU time per second of wall time (1.5 % of one core, DEC-81).
pub const CPU_BUDGET_S_PER_S: f64 = 0.015;
/// V5 budget: the 95th percentile of the CPU time per second (sensors.md section 1).
pub const CPU_P95_BUDGET_S_PER_S: f64 = 0.020;
/// V5 budget: private bytes per process.
pub const PRIVATE_BUDGET_BYTES: f64 = 100e6;
/// Window of the self-cost figures.
const SELF_COST_WINDOW_US: i64 = 3_600_000_000;
/// Window of the gaps and events.
const EVENTS_WINDOW_US: i64 = 86_400_000_000;
/// Gaps and inventory changes listed at most.
const MAX_LISTED: usize = 10;

/// One native provider as its factory answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLine {
    /// The provider's name in the native list.
    pub name: String,
    /// `Ok(series count)` or why it cannot run.
    pub state: Result<usize, (ReasonCode, String)>,
}

/// Runs every factory once (non-elevated) and drops the providers.
pub fn run_factories(factories: &[(&str, Factory)]) -> Vec<SourceLine> {
    factories
        .iter()
        .map(|(name, factory)| SourceLine {
            name: (*name).to_owned(),
            state: match factory() {
                Ok(p) => Ok(p.describe().len()),
                Err(ProviderError::Unavailable { reason, detail }) => Err((reason, detail)),
                Err(ProviderError::Transient(detail)) => Err((ReasonCode::Transient, detail)),
                Err(ProviderError::Absent { reason, detail }) => Err((reason, detail)),
            },
        })
        .collect()
}

/// Whether an unavailable source is expected on some machines (absent or unsupported hardware, features
/// switched off), rather than a problem.
fn expected(reason: ReasonCode) -> bool {
    matches!(
        reason,
        ReasonCode::NotPresent
            | ReasonCode::NotSupported
            | ReasonCode::DisabledByConfig
            | ReasonCode::BuiltWithoutFeature
            | ReasonCode::NeedsUserSession
    )
}

/// An AMD display-driver runtime as the agent would accept it (SG3a D1: catalog signer and version window,
/// `perfy_model::amd_runtime`), checked without loading it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeState {
    /// Not in System32 (no AMD display driver).
    Missing,
    /// An audited build, with its version (its hash is one of the recorded markers).
    Audited(String),
    /// A build of the audited branch within the version window, not an audited one: flagged. `doctor`
    /// does not check its signer (the agent does before loading).
    Unaudited(String),
    /// Refused: the agent's AMD sources are off.
    Refused(String),
}

/// The signer window of a runtime whose audited hashes are `audited` (the entry of `perfy_model::amd_runtime`).
fn amd_window(audited: &[[u8; 32]]) -> perfy_win::vendor::SignerWindow<'_> {
    use perfy_model::amd_runtime as trust;
    perfy_win::vendor::SignerWindow {
        signature: perfy_win::trust::SignatureKind::Catalog,
        signer: trust::SIGNER,
        branch: trust::BRANCH,
        min: perfy_win::pe::FileVersion(trust::MIN_BUILD),
        ends_unix_s: trust::WINDOW_ENDS,
        audited,
    }
}

/// Checks the System32 AMD runtimes against their window: link rule, folders, version window and audited markers,
/// without loading them and without the signature step: `doctor` reports what it read, and the agent checks the
/// catalog signer before it loads a runtime (SG3AR-F05).
pub fn amd_runtimes() -> Vec<(String, RuntimeState)> {
    use perfy_model::amd_runtime as trust;
    use perfy_win::vendor::{self, Build, Links};
    let Ok(system32) = vendor::system32() else {
        return Vec::new();
    };
    [
        (trust::ADLX_DLL, trust::ADLX_MARKERS),
        (trust::ADL_DLL, trust::ADL_MARKERS),
    ]
    .into_iter()
    .map(|(name, markers)| {
        let path = format!("{system32}\\{name}");
        let state = if !Path::new(&path).exists() {
            RuntimeState::Missing
        } else {
            match vendor::assess_window(
                &path,
                &amd_window(markers),
                Links::DriverStore,
                vendor::unix_now(),
            ) {
                Ok(Build::Audited { version }) => RuntimeState::Audited(version.to_string()),
                Ok(Build::Unaudited { version, .. }) => {
                    RuntimeState::Unaudited(version.to_string())
                }
                Err(r) => RuntimeState::Refused(r.to_string()),
            }
        };
        (name.to_owned(), state)
    })
    .collect()
}

/// Store facts; the sizes and the efficiency figures are `None` when redacted (golden test).
#[derive(Debug, Clone, PartialEq)]
pub struct StoreFacts {
    pub file_bytes: Option<u64>,
    pub wal_bytes: Option<u64>,
    /// `PRAGMA quick_check` rows: `["ok"]` when healthy; of every other table while `quarantine_set_aside`.
    pub quick_check: Result<Vec<String>, String>,
    /// The store keeps a damaged quarantine table that an upgrade set aside (BC-3976).
    pub quarantine_set_aside: bool,
    pub series: usize,
    pub raw_bytes_per_sample: Option<f64>,
    pub mb_per_day: Option<f64>,
    pub year_gb: Option<f64>,
    /// While labelled seconds of the last 30 days are of an older classifier version: the relabel's line
    /// (RELABEL, analytics.md §11.3).
    pub labels: Option<String>,
}

/// The collector's self-cost over the window.
#[derive(Debug, Clone, PartialEq)]
pub struct SelfCostFacts {
    /// Seconds of CPU per tick: mean, 95th percentile, samples.
    pub cpu: Option<(f64, f64, usize)>,
    pub working_set: Option<f64>,
    pub private_bytes: Option<f64>,
    pub handles: Option<f64>,
    pub threads: Option<f64>,
    /// Mean busy time of the relabel after a classifier upgrade, seconds per tick (`self.relabel.busy`, part of
    /// the CPU time; N3R-F09); `None` without the series.
    pub relabel: Option<f64>,
    /// Item 530 (BC-977): the seconds of the window whose self-cost samples did not read (a stored block that does not
    /// decode), left out of the figures above, and the first cause; a latest value that such a block may hold is
    /// `None`.
    pub not_read: crate::advice_reads::UnreadSeconds,
}

/// What the PawnIO line of the report says (TM-59, SG5-01).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PawnioCheck {
    /// The device was opened as this account (read and write, closed at once). `unclassified`: the reason this
    /// account's token could not be read (SG5-F08, N3-SG5R-02), so an administrator's open may be what was seen.
    Opened {
        exposure: Exposure,
        unclassified: Option<String>,
    },
    /// SG5-F08: not opened, because the device's DACL admits this account (SYSTEM, or the Administrators group
    /// enabled), so the open would read "exposed" whatever the device's rights are.
    Privileged,
}

/// How doctor's own account stands against the PawnIO device's DACL (SG5-F08).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountClass {
    /// SYSTEM or the Administrators group enabled: the DACL admits it (`perfy_win::token::is_privileged`).
    Privileged,
    /// Any other token: the DACL refuses it, so an open that succeeds shows an exposed device.
    NotPrivileged,
    /// The token could not be read (the error): the device is opened as before.
    Unclassified(String),
}

/// The class of a token read as its user SID and groups, or of a read that failed with an error. The rule is
/// `perfy_win::token::is_privileged` (SG5-F08, N3-SG5R-01, BC-2401: user SYSTEM, or the Administrators group
/// enabled, as the device's DACL `D:P(A;;GA;;;SY)(A;;GA;;;BA)` decides; `TokenElevation` alone does not count);
/// doctor's own policy is that a token that cannot be read is not privileged, so the device is opened.
pub fn classify(token: Result<(String, Vec<(String, u32)>), String>) -> AccountClass {
    match token {
        Ok((user, groups)) if perfy_win::token::is_privileged(&user, &groups) => {
            AccountClass::Privileged
        }
        Ok(_) => AccountClass::NotPrivileged,
        Err(e) => AccountClass::Unclassified(e),
    }
}

/// [`classify`] of this process's token, read with two queries (user and groups, N3-SG5R-02).
pub fn own_account() -> AccountClass {
    classify(perfy_win::token::process_user_and_groups().map_err(|e| e.to_string()))
}

/// The PawnIO line for an account of class `account`: the device is opened (`open`) unless the class is
/// privileged; a token that could not be read keeps the open, and the line names the error.
pub fn pawnio_check(account: &AccountClass, open: &dyn Fn() -> Exposure) -> PawnioCheck {
    let unclassified = match account {
        AccountClass::Privileged => return PawnioCheck::Privileged,
        AccountClass::NotPrivileged => None,
        AccountClass::Unclassified(e) => Some(e.clone()),
    };
    PawnioCheck::Opened {
        exposure: open(),
        unclassified,
    }
}

/// The rows of a table that a read of every row refused (item 519, BC-3329): those that every read of the table leaves
/// out, among the rows it reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRefusals {
    /// The rows refused.
    pub refused: u32,
    /// The rows read: every row of the table.
    pub read: u64,
    /// Why the newest of them (by row id) was refused.
    pub why: String,
}

/// What a read of every row refused (`perfy_store::view::RowsRefused`); `None` when it refused none or did not read.
fn table_refusals(
    read: Result<perfy_store::view::RowsRefused, perfy_store::view::ViewError>,
) -> Option<TableRefusals> {
    let read = read.ok()?;
    let why = read.reason?.to_string();
    (read.refused > 0).then_some(TableRefusals {
        refused: read.refused,
        read: read.read,
        why,
    })
}

/// The stored inventory as the report reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct InventoryFacts {
    /// Rows stored.
    pub stored: u64,
    /// The last snapshot that decodes, among the 16 newest rows (`perfy_store::inventory::latest_read`).
    pub latest: Option<Snapshot>,
    /// Item 330: the rows that read refused (those newer than `latest`, or every row it read when none decodes), and
    /// why the newest of them was; `None` when it refused none.
    pub refused: Option<(u32, String)>,
    /// Item 519: the rows of the table that every read of it refuses (`perfy_store::inventory::refused_rows`, the
    /// read of the keys new to the inventory); `None` when none is.
    pub refused_in_all: Option<TableRefusals>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub now: Timestamp,
    pub database: String,
    pub sources: Vec<SourceLine>,
    /// The AMD runtimes of the agent ([`amd_runtimes`]); empty when not checked (fixtures).
    pub runtimes: Vec<(String, RuntimeState)>,
    /// Whether the PawnIO device opened for this account (TM-59, SG5-01), or why it was not opened (SG5-F08);
    /// `None` when not checked (fixtures).
    pub pawnio: Option<PawnioCheck>,
    /// `Err`: the database could not be opened (and nothing below was read).
    pub store: Result<StoreFacts, String>,
    /// The database did not open because its schema is older than this build's: what a failed schema step of
    /// the migration leaves (freeze review I3: only then is a recorded `migrate` exit a current problem).
    pub store_older_schema: bool,
    /// H4-02 (BC-1052): no `perfy.db` and a `perfy.v0.db` next to it: the FZ-6 rename has not happened yet, or
    /// keeps failing (`datadir::legacy_store_pending`).
    pub legacy_store_pending: bool,
    /// `None` without a stored inventory row.
    pub inventory: Option<InventoryFacts>,
    /// The D3DKMT adapters read now (`perfy_collect::providers::gpu::adapter_rows`, ADAPTER-DOCTOR), or why the
    /// enumeration failed; `None` when not read (fixtures).
    pub adapters: Option<Result<Vec<AdapterRow>, String>>,
    pub self_cost: Option<SelfCostFacts>,
    /// The last gaps of the 1 s timeline in the window, in parts with their cause, and how many parts there were.
    pub gaps: (Vec<GapPart>, usize),
    /// Item 557 (BC-977): the spans of the window whose stored rows of that series do not decode (`QueryResult::corrupt`,
    /// whose data the query returns as a gap), in time order: data not read, named apart and left out of `gaps`, at
    /// most [`MAX_LISTED`] (the newest), and how many there were.
    pub gaps_not_read: (Vec<crate::advice_reads::UnreadSpan>, usize),
    /// The last committed tick of the 1 s timeline.
    pub last_sample: Option<Timestamp>,
    pub events: Vec<Event>,
    /// Item 519 (BC-3329): the event rows of the window that the read of `events` refused, and why the newest of them
    /// (by row id) was; `None` when it refused none.
    pub events_refused: Option<(u32, String)>,
    /// The disk-full rows before the window that the read of `events` looked up for an episode reaching into it and
    /// refused, and why the newest of them was; `None` when it refused none. Apart from `events_refused`, whose rows
    /// lie in the window (519-correctness-1, BC-3436).
    pub events_refused_before: Option<(u32, String)>,
    /// Item 519: the event rows that every read of the events refuses (`perfy_store::event::refused_rows`); `None`
    /// when none is.
    pub events_refused_in_all: Option<TableRefusals>,
    /// The host's recorded exits of the last 24 hours (`host-exits.txt` next to the database, R28b-F02), and
    /// the causes it stays up degraded for now.
    pub host_exits: Vec<(Timestamp, String)>,
    pub host_degraded: Vec<crate::exits::Cause>,
}

fn ctx<E: std::fmt::Display>(what: &'static str) -> impl Fn(E) -> String {
    move |e| format!("{what}: {e}")
}

fn percentile_95(sorted: &[f64]) -> Option<f64> {
    let n = sorted.len();
    if n == 0 {
        return None;
    }
    let rank = (n * 95).div_ceil(100).max(1);
    sorted.get(rank - 1).copied()
}

/// What [`collector_values`] gives: the values by tick (µs) and the spans of the read.
type CollectorValues = (Vec<(i64, f64)>, Vec<crate::advice_reads::UnreadSpan>);

/// The valid values of the series (`metric`, source `collector`) over `[from, to)`, by tick (µs) in time order. Item
/// 530 (BC-977): the spans of the range whose samples did not read (a stored block that does not decode) are added to
/// `unread`; before, they read as seconds without a sample. Item 637 (BC-3771): to a holder
/// ([`crate::advice_reads::NotReadSeries`], at most `MAX_HELD_SPANS` extents) as the read returns them, and the read's
/// spans are returned too, for a reader that checks them against its latest value.
fn collector_values(
    view: &StoreView,
    entries: &[perfy_store::catalogue::SeriesEntry],
    metric: &str,
    (from, to): (Timestamp, Timestamp),
    unread: &mut crate::advice_reads::NotReadSeries,
) -> Option<CollectorValues> {
    let e = entries
        .iter()
        .find(|e| e.metric == metric && e.source == "collector")?;
    let read = crate::advice_reads::read_known(view, e, from, to).ok()?;
    let values = read.usable();
    unread.add(&e.metric, &e.entity, &read.unread);
    Some((values, read.unread))
}

fn self_cost(
    view: &StoreView,
    entries: &[perfy_store::catalogue::SeriesEntry],
    now: Timestamp,
) -> Option<SelfCostFacts> {
    let from = Timestamp::from_micros(now.micros().saturating_sub(SELF_COST_WINDOW_US));
    let to = Timestamp::from_micros(now.micros().saturating_add(1));
    let mut unread = crate::advice_reads::NotReadSeries::default();
    let (cpu_values, _) =
        collector_values(view, entries, "self.cpu.time", (from, to), &mut unread)?;
    let mut sorted: Vec<f64> = cpu_values.iter().map(|p| p.1).collect();
    sorted.sort_by(f64::total_cmp);
    let cpu = percentile_95(&sorted).map(|p95| {
        let mean = sorted.iter().sum::<f64>() / sorted.len() as f64;
        (mean, p95, sorted.len())
    });
    // Item 530: the latest value is not known when a block after it (or, without a value, any block) did not read.
    let mut last = |metric: &str| {
        let (values, spans) = collector_values(view, entries, metric, (from, to), &mut unread)?;
        let latest = values.last().copied();
        let known = match latest {
            Some((t, _)) => crate::advice_reads::unread_after(&spans, t).is_empty(),
            None => spans.is_empty(),
        };
        latest.filter(|_| known).map(|(_, v)| v)
    };
    let (working_set, private_bytes, handles, threads) = (
        last("self.mem.working_set"),
        last("self.mem.private"),
        last("self.handles"),
        last("self.threads"),
    );
    let relabel = collector_values(view, entries, "self.relabel.busy", (from, to), &mut unread)
        .map(|(v, _)| v)
        .filter(|v| !v.is_empty())
        .map(|v| v.iter().map(|p| p.1).sum::<f64>() / v.len() as f64);
    let not_read = unread.seconds();
    Some(SelfCostFacts {
        cpu,
        working_set,
        private_bytes,
        handles,
        threads,
        relabel,
        not_read,
    })
}

/// The note of a self-cost warning while the relabel after a classifier upgrade ran in the window (N3R-F09).
fn relabel_note(c: &SelfCostFacts) -> String {
    c.relabel
        .filter(|s| s.is_finite() && *s > 0.0)
        .map_or_else(String::new, |s| {
            format!(
                "; of which up to {:.2} ms/s for the relabel after a classifier upgrade, which ends once the stored \
                 seconds follow the current rules (DEC-153)",
                s * 1e3
            )
        })
}

/// Gathers the report of the database at `db` (opened read-only) with the given source lines.
pub fn gather(db: &Path, sources: Vec<SourceLine>, now: Timestamp) -> Report {
    let database = db
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let mut report = Report {
        now,
        database,
        sources,
        runtimes: Vec::new(),
        pawnio: None,
        store: Err(String::new()),
        store_older_schema: false,
        legacy_store_pending: false,
        inventory: None,
        adapters: None,
        self_cost: None,
        gaps: (Vec::new(), 0),
        gaps_not_read: (Vec::new(), 0),
        last_sample: None,
        events: Vec::new(),
        events_refused: None,
        events_refused_before: None,
        events_refused_in_all: None,
        host_exits: Vec::new(),
        host_degraded: Vec::new(),
    };
    // The exits file lives in the data directory, next to the database; read even when the store does not open.
    if let Some(dir) = db.parent() {
        report.host_exits = crate::exits::listing(dir, now, EVENTS_WINDOW_US);
        report.host_degraded = crate::exits::degraded(dir, now);
    }
    // H4-02 (BC-1052): a store still under its development name is reported as such, not as an open error.
    if crate::datadir::legacy_store_pending(db) {
        report.legacy_store_pending = true;
        report.store = Err(crate::datadir::missing_store(db));
        return report;
    }
    // TM-41 (BC-847): an administrator may run the doctor on the service's `data\`; no planted link is followed.
    // The files stay held until `view` closes (declared after `_held`, it drops first).
    let _held = match crate::datadir::hold_store_files(db) {
        Ok(held) => held,
        Err(e) => {
            report.store = Err(format!("cannot open the database: {e}"));
            return report;
        }
    };
    let view = match StoreView::open(db) {
        Ok(v) => v,
        Err(e) => {
            report.store_older_schema = matches!(
                e,
                perfy_store::view::ViewError::Db(perfy_store::db::DbError::UnsupportedVersion(v))
                    if v < perfy_store::db::SCHEMA_VERSION
            );
            report.store = Err(format!("cannot open the database: {e}"));
            return report;
        }
    };
    let size = |p: &Path| std::fs::metadata(p).ok().map(|m| m.len());
    let mut wal = db.as_os_str().to_owned();
    wal.push("-wal");
    let entries = view.series().unwrap_or_default();
    let efficiency = view.efficiency().ok();
    report.store = Ok(StoreFacts {
        file_bytes: size(db),
        wal_bytes: size(Path::new(&wal)).or(Some(0)),
        quick_check: view.quick_check().map_err(ctx("quick_check")),
        quarantine_set_aside: view.quarantine_set_aside().unwrap_or(false),
        series: entries.len(),
        raw_bytes_per_sample: efficiency.as_ref().and_then(|e| e.raw_bytes_per_sample()),
        mb_per_day: efficiency.as_ref().and_then(|e| e.day_mb()),
        year_gb: efficiency
            .as_ref()
            .and_then(|e| e.projected_year_file_bytes())
            .map(|b| b / 1e9),
        labels: crate::relabel::inputs_line(
            &view,
            Timestamp::from_micros(
                now.micros()
                    .saturating_sub(crate::workload_cmd::WORKLOAD_DAYS * 86_400_000_000),
            ),
            now,
            crate::workload_cmd::WORKLOAD_DAYS,
        )
        .map(|l| l.trim().to_owned()),
    });
    report.inventory = match (view.inventory_summary(), view.latest_inventory_read()) {
        (Ok((n, _)), Ok(read)) if n > 0 => Some(InventoryFacts {
            stored: n,
            latest: read.snapshot,
            refused: read.reason.map(|why| (read.refused, why.to_string())),
            // Item 519: every row, one at a time (the view's one snapshot: the rows `stored` counts).
            refused_in_all: table_refusals(view.inventory_refused_rows()),
        }),
        _ => None,
    };
    report.self_cost = self_cost(&view, &entries, now);
    let from = Timestamp::from_micros(now.micros().saturating_sub(EVENTS_WINDOW_US));
    // Gaps of the 1 s timeline: the collector's own CPU series, else any 1 s series.
    let one_second = entries
        .iter()
        .find(|e| e.metric == "self.cpu.time" && e.source == "collector")
        .or_else(|| entries.iter().find(|e| e.group.0 == 1));
    // Between the first and the last committed sample only: before the first, the store did not exist; after
    // the last, the collector is stopped (shown as the last sample) or its last seconds are not staged yet.
    report.last_sample = one_second.and_then(|e| e.last_ts);
    let window = one_second.and_then(|e| {
        let from = e.first_ts.map_or(from, |f| f.max(from));
        let to = e.last_ts.map_or(now, |t| t.min(now));
        (from < to).then_some((e, from, to))
    });
    if let Some((e, from, to)) = window
        && let Ok((result, unread)) = crate::advice_reads::query_known(&view, e, (from, to), 1440)
    {
        // Item 311: each gap in parts, each named by what happened in it, as the window gets them. Item 557 (BC-977):
        // the spans of stored rows that do not decode are named as not read, not as time without data.
        let parts = without_unread(
            // An error is a job's interrupt, and the doctor runs in none.
            crate::ipc::handlers::gap_parts(&view, &result).unwrap_or_default(),
            &unread,
            result.period_us.saturating_mul(3) / 2,
        );
        let total = parts.len();
        let listed = parts.into_iter().rev().take(MAX_LISTED).rev().collect();
        report.gaps = (listed, total);
        let total = unread.len();
        let listed = unread.into_iter().rev().take(MAX_LISTED).rev().collect();
        report.gaps_not_read = (listed, total);
    }
    // Item 519: with the rows of the window the read refused, the disk-full rows before it apart, and those of every
    // row of the table.
    if let Ok(read) = view.events_read(from, now) {
        report.events_refused = read.reason.map(|why| (read.refused, why.to_string()));
        report.events_refused_before = read
            .reason_before
            .map(|why| (read.refused_before, why.to_string()));
        report.events = read.events;
    }
    report.events_refused_in_all = table_refusals(view.event_refused_rows());
    report
}

/// Item 557 (BC-977): `parts` without the time of `unread`, the spans of stored rows that do not decode: a part that
/// no record explains ([`perfy_store::event::GapCause::Unknown`], "no data") loses what such a span covers, split
/// around it, and one that a record explains (a sleep, a stop of recording, a full disk, a clock step) keeps it, as
/// that time held no data either way. Review 557-correctness-3: a piece cut beside a span that is no longer than
/// `limit` (the gap limit, 1.5 sampling periods) is left out: on the 1 s tier a gap starts at the last tick read, one
/// period before the block that does not decode, and that tick's own period is no time without data. BOUND: at most
/// one part more per span.
fn without_unread(
    parts: Vec<GapPart>,
    unread: &[crate::advice_reads::UnreadSpan],
    limit: i64,
) -> Vec<GapPart> {
    if unread.is_empty() {
        return parts;
    }
    let mut out = Vec::with_capacity(parts.len().saturating_add(unread.len()));
    for part in parts {
        if part.cause != perfy_store::event::GapCause::Unknown {
            out.push(part);
            continue;
        }
        let mut pieces = vec![(part.from.micros(), part.to.micros())];
        for u in unread {
            pieces = pieces
                .into_iter()
                .flat_map(|(a, b)| {
                    if u.to <= a || b <= u.from {
                        vec![(a, b)]
                    } else {
                        [(a, u.from.min(b)), (u.to.max(a), b)]
                            .into_iter()
                            .filter(|(x, y)| x < y && y.saturating_sub(*x) > limit)
                            .collect()
                    }
                })
                .collect();
        }
        out.extend(pieces.into_iter().map(|(a, b)| GapPart {
            from: Timestamp::from_micros(a),
            to: Timestamp::from_micros(b),
            cause: part.cause,
        }));
    }
    out
}

/// What is wrong, one line each (empty: healthy).
pub fn problems(r: &Report) -> Vec<String> {
    let mut out = Vec::new();
    for s in &r.sources {
        if let Err((reason, detail)) = &s.state
            && !expected(*reason)
        {
            out.push(format!("source {}: {reason:?}: {detail}", s.name));
        }
    }
    if let Some(PawnioCheck::Opened { exposure, .. }) = &r.pawnio
        && let Some(warning) = crate::broker_client::pawnio_exposure_warning(*exposure)
    {
        out.push(format!("PawnIO: {warning}"));
    }
    for (name, state) in &r.runtimes {
        if let RuntimeState::Refused(why) = state {
            out.push(format!(
                "AMD runtime {name}: refused, the agent's AMD sources are off: {why}"
            ));
        }
    }
    match &r.store {
        Err(e) => out.push(format!("store: {e}")),
        Ok(f) => match &f.quick_check {
            Ok(rows) if rows.as_slice() == ["ok"] => {}
            Ok(rows) => out.push(format!(
                "store: quick_check found {} problem(s)",
                rows.len()
            )),
            Err(e) => out.push(format!("store: {e}")),
        },
    }
    // Item 330: a stored row that does not read is damage to the store, as a quick_check finding is. Item 519: one line
    // per table, counted by the read of every row when it read (it counts each refused row once), else by the read that
    // refused them.
    let inventory = r.inventory.as_ref().and_then(|i| {
        i.refused_in_all
            .as_ref()
            .map(|t| (t.refused, t.why.as_str()))
            .or_else(|| i.refused.as_ref().map(|(n, why)| (*n, why.as_str())))
    });
    if let Some((n, why)) = inventory {
        out.push(format!(
            "store: {n} inventory snapshot row(s) refused: {why}"
        ));
    }
    // Without the read of every row: the rows of the window and the disk-full rows before it, each refused row once
    // (the two parts of the read read different rows); the reason of the window's newest, else of those before it.
    let events = r
        .events_refused_in_all
        .as_ref()
        .map(|t| (t.refused, t.why.as_str()))
        .or_else(|| {
            let (within, before) = (&r.events_refused, &r.events_refused_before);
            let n = |p: &Option<(u32, String)>| p.as_ref().map_or(0, |(n, _)| *n);
            within
                .as_ref()
                .or(before.as_ref())
                .map(|(_, why)| (n(within).saturating_add(n(before)), why.as_str()))
        });
    if let Some((n, why)) = events {
        out.push(format!("store: {n} event row(s) refused: {why}"));
    }
    // Item 557 (BC-977): a stored row of the 1 s timeline that does not decode is damage to the store too.
    let (not_read, n) = &r.gaps_not_read;
    if let Some(newest) = not_read.last() {
        out.push(format!(
            "store: {n} stored row(s) of the 1 s timeline in the last 24 h do not decode, their data not read (the \
             newest: {})",
            shown(&newest.cause)
        ));
    }
    if let Some(s) = r.inventory.as_ref().and_then(|i| i.latest.as_ref()) {
        for i in s.items().iter().filter(|i| i.key.ends_with(".error")) {
            out.push(format!("inventory {}: {}", i.key, i.value));
        }
        if let Some(n) = s.get("path.writable").and_then(|v| v.parse::<u32>().ok())
            && n > 0
        {
            out.push(format!(
                "{n} machine PATH director{} writable by non-administrators (advice D8)",
                if n == 1 { "y is" } else { "ies are" }
            ));
        }
    }
    if let Some(c) = &r.self_cost {
        if let Some((mean, _, _)) = c.cpu
            && mean > CPU_BUDGET_S_PER_S
        {
            out.push(format!(
                "self-cost: mean CPU {:.2} ms/s above the budget of 15 ms/s{}",
                mean * 1e3,
                relabel_note(c)
            ));
        }
        // Item 447: the report prints the p95 budget; a p95 above it was never a problem.
        if let Some((_, p95, _)) = c.cpu
            && p95 > CPU_P95_BUDGET_S_PER_S
        {
            out.push(format!(
                "self-cost: p95 CPU {:.2} ms/s above the budget of 20 ms/s{}",
                p95 * 1e3,
                relabel_note(c)
            ));
        }
        if let Some(p) = c.private_bytes
            && p >= PRIVATE_BUDGET_BYTES
        {
            out.push(format!(
                "self-cost: private bytes {:.1} MiB above the budget of {:.1} MiB",
                p / 1_048_576.0,
                PRIVATE_BUDGET_BYTES / 1_048_576.0
            ));
        }
    }
    for e in &r.events {
        match e {
            Event::DiskFull { ts, .. } => {
                out.push(format!("store: disk full at {}", format::utc(*ts)))
            }
            Event::Quarantine { ts, .. } => {
                out.push(format!(
                    "store: a row was quarantined at {}",
                    format::utc(*ts)
                ));
            }
            _ => {}
        }
    }
    // R2-F05: a failed schema step makes every start exit; reported while the store still does not open because
    // its schema is older (a later start that migrated it leaves only the listing; another open failure, a
    // locked or foreign file, is its own problem, freeze review I3).
    if r.store.is_err()
        && r.store_older_schema
        && let Some((t, _)) = r
            .host_exits
            .iter()
            .rev()
            .find(|(_, key)| key == crate::exits::Cause::Migrate.key())
    {
        out.push(format!(
            "store: {}: the schema migration failed at {}; the collector exits at every start until it \
             succeeds (the collector log and the event log name the step and the error)",
            crate::host::MIGRATE_FAILED,
            format::utc(*t)
        ));
    }
    // H4-02 (BC-1052): the FZ-6 rename makes every start exit while it fails (the store line above already says
    // that the store keeps its old name); builds before the `rename` cause recorded it as `migrate`.
    if r.legacy_store_pending
        && let Some((t, _)) = r.host_exits.iter().rev().find(|(_, key)| {
            key == crate::exits::Cause::Rename.key() || key == crate::exits::Cause::Migrate.key()
        })
    {
        out.push(format!(
                "store: {}: {} could not be renamed to {} at {}; the collector exits at every start until it \
                 can (another program may hold the file open, or a stray {}-wal, -shm or {}-journal blocks \
                 the move; the collector log and the event log name the cause)",
                crate::host::RENAME_FAILED,
                crate::datadir::LEGACY_DB_FILE,
                crate::datadir::DB_FILE,
                format::utc(*t),
                crate::datadir::DB_FILE,
                crate::datadir::LEGACY_DB_FILE,
        ));
    }
    for c in &r.host_degraded {
        out.push(format!(
            "host: {} exits for the cause \"{}\" within an hour: the collector runs without {} until the oldest \
             leaves the hour",
            crate::exits::MAX_REPEATS,
            c.key(),
            c.part()
        ));
    }
    out
}

/// Display-safe text for the report: escaped, capped, and with profile folders written as `%USERPROFILE%`
/// (reports are redacted by default, AGENTS.md section 8).
fn shown(raw: &str) -> String {
    sanitize::redacted(raw, &Redaction::from_env(None), sanitize::MAX_LOG_FIELD)
}

fn opt(v: Option<f64>, digits: usize, unit: &str) -> String {
    v.map_or_else(|| "-".to_owned(), |v| format!("{v:.digits$}{unit}"))
}

fn mb(v: Option<u64>) -> String {
    v.map_or_else(|| "-".to_owned(), |b| format!("{:.2} MB", b as f64 / 1e6))
}

/// The inventory lines: one per display, GPU, the pagefile, `.wslconfig` and the PATH summary with the
/// directories that are not admin-only.
fn inventory_lines(s: &Snapshot) -> Vec<String> {
    let get = |k: &str| s.get(k).unwrap_or("-").to_owned();
    let count = |k: &str| s.get(k).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
    let mut out = Vec::new();
    for i in 0..count("display.count") {
        let k = |n: &str| format!("display.{i}.{n}");
        out.push(format!(
            "display {i}: {} {}, VRR {}",
            get(&k("monitor")),
            get(&k("mode")),
            get(&k("vrr"))
        ));
    }
    for i in 0..count("gpu.count") {
        let k = |n: &str| format!("gpu.{i}.{n}");
        out.push(format!(
            "gpu {i}: {}, VRAM {}, largest BAR {}, Resizable BAR {}",
            get(&k("device")),
            get(&k("vram")),
            get(&k("bar_max")),
            get(&k("resizable_bar"))
        ));
    }
    out.push(format!(
        "pagefile: {} ({})",
        get("pagefile.mode"),
        get("pagefile.config")
    ));
    out.push(format!(".wslconfig: {}", get("wsl.config")));
    out.push(format!(
        "PATH: {} entries, {} writable by non-admins, {} by service accounts only, {} missing",
        get("path.entries"),
        get("path.writable"),
        get("path.service_writable"),
        get("path.missing")
    ));
    for i in 0..count("path.entries") {
        let acl = s.get(&format!("path.{i:03}.acl")).unwrap_or("-");
        if acl != "admin-only" {
            out.push(format!(
                "  {}: {acl}",
                shown(s.get(&format!("path.{i:03}.dir")).unwrap_or("-"))
            ));
        }
    }
    // CP2-10, gap G4 (cpu-support.md §4.1): the energy-meter channels whose names the power provider does not
    // know, which it stores nothing for (an Intel RAPL name not mapped yet, for instance).
    if let Some(channels) = s.get("emi.unknown_channels").filter(|c| !c.is_empty()) {
        out.push(format!(
            "energy meter: channels not read (unknown names): {}",
            shown(channels)
        ));
    }
    for item in s.items().iter().filter(|i| i.key.ends_with(".error")) {
        out.push(format!("{}: {}", item.key, shown(&item.value)));
    }
    out
}

/// One line per D3DKMT adapter for testers (ADAPTER-DOCTOR, npu.md section 5.2): its PCI ids, its type bits with
/// their names, Perfy's class and placement, its PCI base class, its device power state and the engine type names of
/// its LUID; `-` for what is unknown. No LUID, no PnP instance part beyond the ids, no serial number.
pub fn adapter_lines(rows: &[AdapterRow]) -> Vec<String> {
    use perfy_win::d3dkmt::{self, adapter_type};
    rows.iter()
        .enumerate()
        .map(|(i, r)| {
            let id = r
                .ven_dev
                .map_or_else(|| "-".to_owned(), |(v, d)| format!("{v:04X}:{d:04X}"));
            let flags = r.flags.map_or_else(
                || "-".to_owned(),
                |f| {
                    let mut names: Vec<String> = adapter_type::names(f)
                        .into_iter()
                        .map(str::to_owned)
                        .collect();
                    let reserved = f & !adapter_type::KNOWN;
                    if reserved != 0 {
                        names.push(format!("reserved 0x{reserved:08X}"));
                    }
                    if names.is_empty() {
                        names.push("none".to_owned());
                    }
                    format!("0x{f:08X} ({})", names.join(", "))
                },
            );
            let class = r.flags.map_or("-", |f| d3dkmt::classify(f).name());
            let base = r
                .pci_base_class
                .map_or_else(|| "-".to_owned(), |b| format!("0x{b:02X}"));
            let power = r.power.map_or("-", |p| p.name());
            let engines = if r.engines.is_empty() {
                "-".to_owned()
            } else {
                r.engines.join(", ")
            };
            format!(
                "adapter {i}: {id}, flags {flags}, class {class}, placed {}, PCI class {base}, power {power}, \
                 engines: {engines}",
                r.placed
            )
        })
        .collect()
}

/// What an open of the PawnIO device as this account saw.
fn exposure_text(e: Exposure) -> String {
    match e {
        Exposure::Exposed => {
            "EXPOSED: the device opens for this non-administrator account (see Result)".to_owned()
        }
        Exposure::NotExposed => "not exposed to this account (access denied)".to_owned(),
        Exposure::Absent => "absent (PawnIO not installed or its driver not running)".to_owned(),
        Exposure::Unknown(code) => format!("check failed, Win32 error {code}"),
    }
}

/// Renders the report.
pub fn render(r: &Report) -> String {
    let mut out = format!("perfy-collector doctor, {}\n", format::utc(r.now));
    out.push_str("\nSources (native providers started here, not elevated)\n");
    let mut t = Table::new(&[("provider", false), ("status", false), ("series", true)]);
    for s in &r.sources {
        let (status, series) = match &s.state {
            Ok(n) => ("ok".to_owned(), n.to_string()),
            Err((reason, detail)) => (
                format!("unavailable, {reason:?}: {}", shown(detail)),
                "-".to_owned(),
            ),
        };
        t.row(vec![s.name.clone(), status, series]);
    }
    for line in t.render().lines() {
        out.push_str(&format!("  {line}\n"));
    }
    if !r.runtimes.is_empty() {
        out.push_str(
            "\nAMD runtimes (link rule, folder rights, version window and audited builds; the signer is not checked here, the agent checks it before loading)\n",
        );
        for (name, state) in &r.runtimes {
            let text = match state {
                RuntimeState::Missing => "not installed".to_owned(),
                RuntimeState::Audited(v) => format!("{v}, an audited build"),
                RuntimeState::Unaudited(v) => {
                    format!(
                        "{v}, within the version window (signer not checked here): NOT AN AUDITED BUILD (review due)"
                    )
                }
                RuntimeState::Refused(why) => format!("refused: {}", shown(why)),
            };
            out.push_str(&format!("  {name}: {text}\n"));
        }
    }
    if let Some(check) = &r.pawnio {
        let text = match check {
            PawnioCheck::Privileged => "not checked: this account is SYSTEM or an administrator, \
                                        which the device always admits; run doctor as a standard \
                                        user, or from a window that is not elevated, to check it"
                .to_owned(),
            PawnioCheck::Opened {
                exposure,
                unclassified,
            } => {
                let text = exposure_text(*exposure);
                match unclassified {
                    None => text,
                    Some(e) => format!("{text} (account not classified: {e})"),
                }
            }
        };
        out.push_str(
            "\nPawnIO device (opened as this account for read and write, closed at once, \
             no I/O control; not opened for SYSTEM or an administrator)\n",
        );
        out.push_str(&format!("  {text}\n"));
    }
    out.push_str(&format!("\nStore ({})\n", r.database));
    match &r.store {
        Err(e) => out.push_str(&format!("  {e}\n")),
        Ok(f) => {
            out.push_str(&format!(
                "  schema: matches this build (read-only open)\n  file {}, WAL {}, {} series\n",
                mb(f.file_bytes),
                mb(f.wal_bytes),
                f.series
            ));
            let check = match &f.quick_check {
                Ok(rows) if rows.as_slice() == ["ok"] => "ok".to_owned(),
                Ok(rows) => format!("{} problem(s): {}", rows.len(), rows.join("; ")),
                Err(e) => e.clone(),
            };
            out.push_str(&format!("  quick_check: {}\n", shown(&check)));
            // BC-3976: no problem of its own, since nothing can be done about it; other damage is, by the line above.
            if f.quarantine_set_aside {
                out.push_str(&format!(
                    "  quarantine: the upgrade to schema version 3 found the table of the rows moved to quarantine \
                     damaged. Perfy uses a new table and keeps the damaged one in the store as {}: it does not read it, \
                     and no history setting deletes it. The check above is that of every other table{}. The store file \
                     no longer shrinks when data is deleted; Perfy uses its free space again\n",
                    perfy_store::quarantine_step::SET_ASIDE,
                    if check == "ok" {
                        ": recording and the other data are not affected"
                    } else {
                        ""
                    }
                ));
            }
            out.push_str(&format!(
                "  efficiency: {} B per raw sample, {} per day, {} after one year\n",
                opt(f.raw_bytes_per_sample, 3, ""),
                opt(f.mb_per_day, 2, " MB"),
                opt(f.year_gb, 2, " GB")
            ));
            if let Some(line) = &f.labels {
                out.push_str(&format!("  {line}\n"));
            }
        }
    }
    out.push_str("\nInventory\n");
    match &r.inventory {
        None => out.push_str("  no snapshot stored\n"),
        Some(i) => {
            match &i.latest {
                Some(s) => out.push_str(&format!(
                    "  {} snapshot(s) stored, the last taken {}\n",
                    i.stored,
                    format::utc(s.taken_at)
                )),
                None => out.push_str(&format!(
                    "  {} snapshot(s) stored, none readable\n",
                    i.stored
                )),
            }
            // Item 330: the rows the read refused, newer than the snapshot shown (all it read when none reads).
            if let Some((n, why)) = &i.refused {
                let which = if i.latest.is_some() {
                    "newer row(s) refused"
                } else {
                    "row(s) read, all refused"
                };
                out.push_str(&format!("  {n} {which} (the newest: {why})\n"));
            }
            // Item 519: the rows that every read of the table refuses, wherever they are.
            if let Some(t) = &i.refused_in_all {
                out.push_str(&format!(
                    "  {} of the {} row(s) refused (the newest: {}): the inventory history (Compare, Explain, the \
                     names of removed devices) is read without them\n",
                    t.refused, t.read, t.why
                ));
            }
            for line in i.latest.iter().flat_map(inventory_lines) {
                out.push_str(&format!("  {line}\n"));
            }
        }
    }
    if let Some(adapters) = &r.adapters {
        out.push_str(
            "\nGraphics and compute adapters (D3DKMT, read now; PCI ids only, no LUID or instance id)\n",
        );
        match adapters {
            Ok(rows) if rows.is_empty() => out.push_str("  none listed\n"),
            Ok(rows) => {
                for line in adapter_lines(rows) {
                    out.push_str(&format!("  {line}\n"));
                }
            }
            Err(e) => out.push_str(&format!("  not read: {}\n", shown(e))),
        }
    }
    out.push_str("\nSelf-cost of the collector (last hour)\n");
    match &r.self_cost {
        None => out.push_str("  no self-cost series stored\n"),
        Some(c) => {
            let cpu = c.cpu.map_or_else(
                || "no valid sample".to_owned(),
                |(mean, p95, n)| {
                    format!(
                        "mean {:.2} ms/s, p95 {:.2} ms/s over {n} s (budget: mean 15 ms/s, p95 20 ms/s)",
                        mean * 1e3,
                        p95 * 1e3
                    )
                },
            );
            out.push_str(&format!("  CPU: {cpu}\n"));
            if let Some(s) = c.relabel.filter(|s| s.is_finite() && *s > 0.0) {
                out.push_str(&format!(
                    "  of which the relabel after a classifier upgrade: mean {:.2} ms/s (busy time, an upper bound)\n",
                    s * 1e3
                ));
            }
            out.push_str(&format!(
                "  latest: working set {}, private {} (budget {:.1} MiB), {} handles, {} threads\n",
                opt(c.working_set.map(|b| b / 1_048_576.0), 1, " MiB"),
                opt(c.private_bytes.map(|b| b / 1_048_576.0), 1, " MiB"),
                PRIVATE_BUDGET_BYTES / 1_048_576.0,
                opt(c.handles, 0, ""),
                opt(c.threads, 0, "")
            ));
            // Item 530 (BC-977): the samples a stored block that does not decode held, left out above ("-" for a
            // latest value it may hold).
            if let Some(cause) = c.not_read.cause.as_ref().filter(|_| c.not_read.seconds > 0) {
                out.push_str(&format!(
                    "  not read: {} s of samples, left out ({})\n",
                    c.not_read.seconds,
                    shown(cause)
                ));
            }
        }
    }
    out.push_str("\nGaps and events (last 24 h)\n");
    let (gaps, total) = &r.gaps;
    out.push_str(&format!(
        "  last sample of the 1 s timeline: {}\n",
        r.last_sample.map_or_else(|| "none".to_owned(), format::utc)
    ));
    out.push_str(&format!("  gaps of the 1 s timeline: {total}\n"));
    for g in gaps {
        out.push_str(&format!(
            "    {} to {} ({}): {}\n",
            format::utc(g.from),
            format::utc(g.to),
            format::span(g.to.micros().saturating_sub(g.from.micros())),
            g.cause.label()
        ));
    }
    // Item 557 (BC-977): the stored rows that do not decode, not read rather than without data.
    let (not_read, n) = &r.gaps_not_read;
    if *n > 0 {
        out.push_str(&format!(
            "  not read in the 1 s timeline (stored data that does not decode): {n}\n"
        ));
        for u in not_read {
            out.push_str(&format!(
                "    {} to {} ({}): not read ({})\n",
                format::utc(Timestamp::from_micros(u.from)),
                format::utc(Timestamp::from_micros(u.to)),
                format::span(u.to.saturating_sub(u.from)),
                shown(&u.cause)
            ));
        }
    }
    let count = |f: fn(&Event) -> bool| r.events.iter().filter(|e| f(e)).count();
    out.push_str(&format!(
        "  events: {} suspend, {} resume, {} clock step, {} disk full, {} quarantine, {} inventory change\n",
        count(|e| matches!(e, Event::Suspend { .. })),
        count(|e| matches!(e, Event::Resume { .. })),
        count(|e| matches!(e, Event::TimeStep { .. })),
        count(|e| matches!(e, Event::DiskFull { .. })),
        count(|e| matches!(e, Event::Quarantine { .. })),
        count(|e| matches!(e, Event::InventoryChange { .. })),
    ));
    for e in r
        .events
        .iter()
        .filter(|e| matches!(e, Event::InventoryChange { .. }))
        .take(MAX_LISTED)
    {
        if let Event::InventoryChange { ts, key, old, new } = e {
            out.push_str(&format!(
                "    {} {key}: {} -> {}\n",
                format::utc(*ts),
                shown(old.as_deref().unwrap_or("(none)")),
                shown(new.as_deref().unwrap_or("(none)"))
            ));
        }
    }
    // Item 519: the event rows refused, of the window, the disk-full rows before it, and of the whole table (listed
    // only when there are some).
    if let Some((n, why)) = &r.events_refused {
        out.push_str(&format!(
            "  {n} event row(s) of the last 24 h refused (the newest: {why}): left out of the events and the causes \
             of gaps above\n"
        ));
    }
    if let Some((n, why)) = &r.events_refused_before {
        out.push_str(&format!(
            "  {n} disk-full event row(s) from before the last 24 h refused (the newest: {why}): a disk-full episode \
             that reaches into the last 24 h may be missing from the events and the causes of gaps above\n"
        ));
    }
    if let Some(t) = &r.events_refused_in_all {
        out.push_str(&format!(
            "  {} of the {} stored event row(s) refused (the newest: {}): the timeline, Sessions, Advice, Compare \
             and the causes of gaps are read without them\n",
            t.refused, t.read, t.why
        ));
    }
    // Listed only when there are exits, so a healthy report is unchanged.
    if !r.host_exits.is_empty() {
        out.push_str(&format!(
            "\nHost exits ({}, last 24 h)\n",
            crate::exits::FILE
        ));
        for (t, key) in &r.host_exits {
            out.push_str(&format!(
                "  {} {key} ({})\n",
                format::utc(*t),
                crate::exits::part_of(key).unwrap_or("unknown part")
            ));
        }
    }
    let found = problems(r);
    if found.is_empty() {
        out.push_str("\nResult: no problem found\n");
    } else {
        out.push_str(&format!("\nResult: {} problem(s)\n", found.len()));
        for p in &found {
            out.push_str(&format!("  - {}\n", shown(p)));
        }
    }
    out
}

/// The command: runs the native factories and, unless `account` ([`own_account`]) is privileged, the PawnIO
/// exposure check `pawnio` ([`pawnio_check`]), lists the D3DKMT adapters for testers (ADAPTER-DOCTOR: an
/// informational section, never a problem), gathers and prints the report; an error (exit code 1) when the report
/// lists a problem.
pub fn run(
    db: &Path,
    factories: &[(&str, Factory)],
    now: Timestamp,
    account: &AccountClass,
    pawnio: &dyn Fn() -> Exposure,
    out: &mut dyn std::io::Write,
) -> Result<(), String> {
    let mut report = gather(db, run_factories(factories), now);
    report.runtimes = amd_runtimes();
    report.pawnio = Some(pawnio_check(account, pawnio));
    report.adapters =
        Some(perfy_collect::providers::gpu::adapter_rows().map_err(|e| e.to_string()));
    out.write_all(render(&report).as_bytes())
        .map_err(|e| format!("cannot write the report: {e}"))?;
    match problems(&report).len() {
        0 => Ok(()),
        n => Err(format!("doctor found {n} problem(s)")),
    }
}

#[cfg(test)]
#[path = "doctor_tests.rs"]
pub(crate) mod tests;
