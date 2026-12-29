//! Read-only queries of the store (`perfy-collector query ...`), without the runtime.
//!
//! The database is opened read-only through the store's view ([`StoreView`]) next to a running console
//! host (WAL readers do not block the writer). The writer's open block lives in its memory; the view
//! rebuilds it from the committed stage rows as `Writer::resume` replays them, so `now` and `history`
//! include the samples of the last 5 s stage interval at most. `now` shows each series' latest sample that
//! is valid or flagged (from the open block, else at the series' committed last tick, without a scan).
//! Stage rows that cannot be replayed are skipped and counted (only the writer moves rows to quarantine).
//!
//! `history` lists each gap in parts, each named from the store events around it (recording stopped, suspend, disk
//! full, clock step, or no data when nothing explains it: the collector was not running), as the window gets them.
//!
//! `top` sums the stored process rows of each image name over the range (sealed process blobs and the open
//! block): CPU share of every process's CPU time (the "other" buckets included), the mean number of logical
//! processors busy over the ticks with process data, the largest private bytes of one instance and the I/O
//! bytes read and written. Image names are printed through `perfy_model::sanitize` (escaped, at most 260 bytes).

use crate::cli::{HistoryArgs, Query, TopArgs, TopResource};
use crate::format::{self, Table};
use perfy_model::frame::GroupId;
use perfy_model::time::Timestamp;
use perfy_model::units::Unit;
use perfy_store::catalogue::{GroupEntry, SeriesEntry};
use perfy_store::proc_query::TopBy;
use perfy_store::query::Tier;
use perfy_store::stats::Efficiency;
use perfy_store::view::StoreView;
use std::collections::BTreeMap;
use std::path::Path;

/// Pixel columns of a history table (fewer when the range holds fewer samples).
pub const HISTORY_COLUMNS: u32 = 30;
/// Gaps listed by `history` before the rest is counted.
const MAX_GAPS_LISTED: usize = 10;
/// Images listed by `top`.
pub const TOP_IMAGES: usize = 15;

/// Prefixes an error with what was being done.
fn ctx<E: std::fmt::Display>(context: &str) -> impl Fn(E) -> String + '_ {
    move |e| format!("{context}: {e}")
}

/// The classifier's configuration for Explain (M8.15): the `[analytics]` app map of the `config.toml` next to
/// the data directory's database (the console host's), else one level up (the service's
/// `C:\ProgramData\Perfy\config.toml` above its `data` folder); the compiled defaults without a file. A file
/// that is rejected gives the defaults and a note.
pub fn explain_config(db_path: &Path) -> (perfy_analyze::ClassifierConfig, Option<String>) {
    let dir = db_path.parent().unwrap_or(Path::new("."));
    let candidates = [
        Some(dir.join(crate::config_file::FILE_NAME)),
        dir.parent().map(|p| p.join(crate::config_file::FILE_NAME)),
    ];
    for path in candidates.into_iter().flatten() {
        match crate::config_file::read(&path) {
            Ok(Some(c)) => return (crate::analytics::classifier_config(&c.analytics), None),
            Ok(None) => {}
            Err(e) => {
                return (
                    perfy_analyze::ClassifierConfig::default(),
                    Some(format!(
                        "note: {e}; the explanation uses the compiled defaults\n"
                    )),
                );
            }
        }
    }
    (perfy_analyze::ClassifierConfig::default(), None)
}

/// Runs a query against the database at `db_path`; `now` is the default end of a history range.
pub fn run(db_path: &Path, query: &Query, now: Timestamp) -> Result<String, String> {
    if !db_path.is_file() {
        return Err(crate::datadir::missing_store(db_path));
    }
    // TM-41 (BC-847): an administrator may query the service's `data\`; no planted link is followed.
    // The files stay held until `view` closes (declared after `_held`, it drops first).
    let _held = crate::datadir::hold_store_files(db_path)?;
    let view = StoreView::open(db_path).map_err(ctx("cannot open the database"))?;
    let entries = || view.series().map_err(ctx("catalogue"));
    let groups = || view.groups().map_err(ctx("catalogue"));
    let mut out = match query {
        Query::Series => return Ok(render_series(&entries()?, &groups()?)),
        Query::Stats => {
            let e = view.efficiency().map_err(ctx("statistics"))?;
            return Ok(render_stats(&e));
        }
        Query::History(args) => render_history(&entries()?, &groups()?, args, now, &view)?,
        Query::Top(args) => render_top(args, now, &view)?,
        Query::Advice { end } => crate::advice_cmd::render(&view, end.unwrap_or(now))?,
        Query::Compare(args) => {
            let [a, b] = match args.windows {
                crate::cli::CompareWindows::Explicit { a, b } => [a, b],
                crate::cli::CompareWindows::Around { at, days } => {
                    crate::compare_cmd::around(at, days, now)
                }
            };
            let names = match args.windows {
                crate::cli::CompareWindows::Explicit { .. } => ("A", "B"),
                crate::cli::CompareWindows::Around { .. } => ("before", "after"),
            };
            let filter = crate::compare_cmd::Filter {
                workload: args.workload,
                label: args.label.clone(),
            };
            // What Compare reads with a fallback is said on standard error, as by the console host.
            let log = crate::logging::console(db_path.parent().unwrap_or(db_path));
            crate::compare_cmd::compare(&view, a, b, &filter, names, &log)?.render()
        }
        Query::Timeline(args) => crate::timeline::render_timeline(
            &view,
            args.minutes,
            args.end.unwrap_or(now),
            args.per,
        )?,
        Query::Explain(at) => {
            let (cfg, note) = explain_config(db_path);
            let mut text = crate::timeline::render_explain(&view, *at, &cfg)?;
            if let Some(note) = note {
                text.push_str(&note);
            }
            text
        }
        Query::Now => render_now(&entries()?, &view)?,
    };
    let skipped = view.skipped_stage_rows().map_err(ctx("stage rows"))?;
    if skipped > 0 {
        out.push_str(&format!(
            "note: {skipped} stage row(s) could not be read and were skipped\n"
        ));
    }
    Ok(out)
}

fn unit_of(e: &SeriesEntry) -> Option<Unit> {
    Unit::from_code(e.unit)
}

fn unit_label(unit: Option<Unit>) -> String {
    match unit {
        Some(Unit::Ratio) => "%".to_owned(),
        Some(u) => u.symbol().to_owned(),
        None => "?".to_owned(),
    }
}

fn kind_label(kind: u8) -> &'static str {
    match kind {
        1 => "gauge",
        2 => "delta",
        3 => "state",
        _ => "?",
    }
}

fn show_value(e: &SeriesEntry, v: f64) -> String {
    match unit_of(e) {
        Some(unit) => format::value(unit, &e.metric, e.scale, v),
        None => format!("{v}"),
    }
}

pub fn render_series(entries: &[SeriesEntry], groups: &[GroupEntry]) -> String {
    let group_label: BTreeMap<GroupId, String> = groups
        .iter()
        .map(|g| {
            (
                g.id,
                format!("{} {} ({})", g.id.0, g.name, format::span(g.period_us)),
            )
        })
        .collect();
    let mut t = Table::new(&[
        ("id", true),
        ("metric", false),
        ("entity", false),
        ("source", false),
        ("unit", false),
        ("kind", false),
        ("resolution", true),
        ("group", false),
    ]);
    for e in entries {
        let unit = unit_of(e);
        t.row(vec![
            e.id.0.to_string(),
            e.metric.clone(),
            e.entity.clone(),
            e.source.clone(),
            unit_label(unit),
            kind_label(e.kind).to_owned(),
            unit.map_or_else(|| e.scale.to_string(), |u| format::resolution(u, e.scale)),
            group_label
                .get(&e.group)
                .cloned()
                .unwrap_or_else(|| e.group.0.to_string()),
        ]);
    }
    format!(
        "{} series in {} sample group(s)\n{}",
        entries.len(),
        groups.len(),
        t.render()
    )
}

/// The latest sample of every series that is valid or flagged. Review 530-correctness-5 (BC-3441): a series whose
/// newest block does not decode (no sample of it in the open block) reads "not read" with that block, never "no data";
/// so does one whose newest block was moved to quarantine (item 529).
pub fn render_now(entries: &[SeriesEntry], view: &StoreView) -> Result<String, String> {
    let mut t = Table::new(&[
        ("id", true),
        ("metric", false),
        ("entity", false),
        ("source", false),
        ("value", true),
        ("flags", false),
        ("time (UTC)", false),
    ]);
    let mut corrupt = 0;
    for e in entries {
        let read = view.latest(e.id).map_err(ctx("read"))?;
        corrupt += read.corrupt.len();
        let (value, flags, time) = match read.points.last() {
            Some(p) => (
                p.value
                    .map_or_else(|| "invalid".to_owned(), |v| show_value(e, v)),
                format::flags(p.flags),
                format::utc(p.ts),
            ),
            None => match read.corrupt.first() {
                Some(c) => (
                    format!(
                        "not read (the block of {} does not decode)",
                        format::utc(c.ts)
                    ),
                    String::new(),
                    "-".to_owned(),
                ),
                // Item 529 (BC-977): the block of the series' last tick moved to quarantine.
                None => match e.last_ts.map_or(Ok(None), |last| {
                    crate::advice_reads::quarantined_at(view, e, last).map_err(ctx("read"))
                })? {
                    Some(q) => (
                        format!(
                            "not read (the block of {} does not decode and was moved to quarantine)",
                            format::utc(q.ts)
                        ),
                        String::new(),
                        "-".to_owned(),
                    ),
                    None => ("no data".to_owned(), String::new(), "-".to_owned()),
                },
            },
        };
        t.row(vec![
            e.id.0.to_string(),
            e.metric.clone(),
            e.entity.clone(),
            e.source.clone(),
            value,
            flags,
            time,
        ]);
    }
    let mut out = t.render();
    if corrupt > 0 {
        out.push_str(&format!(
            "note: {corrupt} sealed row(s) failed to decode and read as gaps\n"
        ));
    }
    Ok(out)
}

fn tier_label(tier: Tier) -> &'static str {
    match tier {
        Tier::Raw => "raw",
        Tier::L1 => "1-min rollups",
        Tier::L2 => "1-h rollups",
    }
}

/// The series named by `args` over the requested range, as a table of pixel columns and a sparkline.
pub fn render_history(
    entries: &[SeriesEntry],
    groups: &[GroupEntry],
    args: &HistoryArgs,
    now: Timestamp,
    view: &StoreView,
) -> Result<String, String> {
    let named: Vec<&SeriesEntry> = entries.iter().filter(|e| e.metric == args.metric).collect();
    if named.is_empty() {
        return Err(format!(
            "no series has the metric {:?}; run the series query for the catalogue",
            args.metric
        ));
    }
    let matching: Vec<&SeriesEntry> = named
        .iter()
        .copied()
        .filter(|e| args.entity.as_ref().is_none_or(|k| &e.entity == k))
        .collect();
    let e = match matching.as_slice() {
        [one] => *one,
        [] => {
            return Err(format!(
                "no series {:?} has the entity {:?}; entities: {}",
                args.metric,
                args.entity.as_deref().unwrap_or_default(),
                named
                    .iter()
                    .map(|e| e.entity.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        several => {
            return Err(format!(
                "several series have the metric {:?}; choose one with --entity: {}",
                args.metric,
                several
                    .iter()
                    .map(|e| format!("{} (source {})", e.entity, e.source))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    };
    let to = args.end.unwrap_or(now);
    let range = i64::try_from(args.minutes)
        .unwrap_or(i64::MAX)
        .saturating_mul(60_000_000);
    let from = Timestamp::from_micros(to.micros().saturating_sub(range));
    let period = groups
        .iter()
        .find(|g| g.id == e.group)
        .map_or(1_000_000, |g| g.period_us)
        .max(1);
    let px = u32::try_from((range / period).clamp(1, i64::from(HISTORY_COLUMNS))).unwrap_or(1);
    // Item 585 (BC-3546): with the spans of the range whose stored data were not read, as the chart replies carry them.
    // Review 585-robustness-2: the history is printed also when the spans do not read (a damaged quarantine table),
    // with a line that says so.
    let result = view
        .query_series(e.id, from, to, px)
        .map_err(ctx("query"))?;
    let unread = match crate::advice_reads::envelope_unread(view, e, &result, (from, to)) {
        Ok(unread) => Ok(unread),
        Err(err) if err.is_interrupt() => return Err(ctx("query")(err)),
        Err(err) => Err(err),
    };
    let width = range / i64::from(px);
    let column_start = |index: u32| {
        let offset = i128::from(range) * i128::from(index) / i128::from(px);
        Timestamp::from_micros(from.micros() + offset as i64)
    };
    let mut out = format!(
        "{} {} (source {})\nrange {} to {} ({}), tier {}, {} column(s) of {}\n",
        e.metric,
        e.entity,
        e.source,
        format::utc(from),
        format::utc(to),
        format::span(range),
        tier_label(result.tier),
        px,
        format::span(width),
    );
    let mut t = Table::new(&[
        ("from (UTC)", false),
        ("min", true),
        ("max", true),
        ("last", true),
    ]);
    for c in &result.columns {
        t.row(vec![
            format::utc(column_start(c.index)),
            show_value(e, c.min),
            show_value(e, c.max),
            show_value(e, c.last),
        ]);
    }
    if result.columns.is_empty() {
        out.push_str("no samples in this range\n");
    } else {
        out.push_str(&t.render());
    }
    let parts = view
        .gap_parts(&result.gaps, result.gap_slack())
        .map_err(ctx("events"))?;
    if parts.is_empty() {
        out.push_str("gaps: none\n");
    } else {
        out.push_str(&format!("gaps: {}\n", parts.len()));
        for g in parts.iter().take(MAX_GAPS_LISTED) {
            out.push_str(&format!(
                "  {} to {} ({}): {}\n",
                format::utc(g.from),
                format::utc(g.to),
                format::span(g.to.micros_since(g.from)),
                g.cause.label()
            ));
        }
        if parts.len() > MAX_GAPS_LISTED {
            out.push_str(&format!(
                "  ... and {} more\n",
                parts.len() - MAX_GAPS_LISTED
            ));
        }
    }
    let mut maxima = vec![None; px as usize];
    for c in &result.columns {
        if let Some(slot) = maxima.get_mut(c.index as usize) {
            *slot = Some(c.max);
        }
    }
    out.push_str(&format!("max per column: {}\n", format::sparkline(&maxima)));
    match &unread {
        Ok(unread) => out.push_str(&not_read_text(unread, (from, to))),
        Err(err) => out.push_str(&format!(
            "not read: unknown, the spans whose stored data were not read could not be read ({err}); \
             the gaps above may hold some\n"
        )),
    }
    Ok(out)
}

/// Item 585 (BC-3546): the lines of `query history` for the spans of `[from, to)` whose stored data were not read
/// (`advice_reads::query_known`: the stored rows that do not decode, and the raw rows moved to quarantine where the
/// query read raw data), merged as the chart replies merge them: "not read: N span(s), counted in the gaps above", then
/// each span with its length and cause, at most [`MAX_GAPS_LISTED`]; nothing without one. Before, the command printed a
/// count of the rows that do not decode, and nothing for a moved row.
fn not_read_text(
    unread: &[crate::advice_reads::UnreadSpan],
    range: (Timestamp, Timestamp),
) -> String {
    use perfy_wire::timeline::NotReadCause;
    let (spans, left_out) =
        crate::ipc::timeline_wire::not_read_spans_at_most(unread, range, usize::MAX);
    if spans.is_empty() {
        return String::new();
    }
    let mut out = format!(
        "not read: {} span(s), counted in the gaps above\n",
        spans.len().saturating_add(left_out as usize)
    );
    for s in spans.iter().take(MAX_GAPS_LISTED) {
        out.push_str(&format!(
            "  {} to {} ({}): {}\n",
            format::utc(s.from),
            format::utc(s.to),
            format::span(s.to.micros_since(s.from)),
            match s.cause {
                NotReadCause::Undecodable => "the stored data do not decode",
                NotReadCause::Quarantined => {
                    "the stored data do not decode and were moved to quarantine"
                }
            }
        ));
    }
    if spans.len() > MAX_GAPS_LISTED {
        out.push_str(&format!(
            "  ... and {} more\n",
            spans.len() - MAX_GAPS_LISTED
        ));
    }
    out
}

fn top_by(by: TopResource) -> (TopBy, &'static str) {
    match by {
        TopResource::Cpu => (TopBy::Cpu, "CPU time"),
        TopResource::Memory => (TopBy::Memory, "private bytes"),
        TopResource::Io => (TopBy::Io, "I/O bytes"),
    }
}

fn percent(part: i64, whole: i64) -> String {
    if whole > 0 {
        format!("{:.1} %", part as f64 * 100.0 / whole as f64)
    } else {
        "-".to_owned()
    }
}

/// The processes with the most CPU time, private bytes or I/O over the range.
pub fn render_top(args: &TopArgs, now: Timestamp, view: &StoreView) -> Result<String, String> {
    let to = args.end.unwrap_or(now);
    let range = i64::try_from(args.minutes)
        .unwrap_or(i64::MAX)
        .saturating_mul(60_000_000);
    let from = Timestamp::from_micros(to.micros().saturating_sub(range));
    let (by, label) = top_by(args.by);
    let top = view
        .top_processes(from, to, by, TOP_IMAGES)
        .map_err(ctx("process query"))?;
    let mut out = format!(
        "top processes by {label}, {} to {} ({}), {} tick(s) with process data\n",
        format::utc(from),
        format::utc(to),
        format::span(range),
        top.ticks
    );
    if top.entries.is_empty() {
        out.push_str("no process data in this range\n");
    } else {
        let mut t = Table::new(&[
            ("image", false),
            ("instances", true),
            ("CPU share", true),
            ("avg LPs", true),
            ("private max", true),
            ("I/O", true),
        ]);
        let ticks = top.ticks.max(1) as f64;
        for e in &top.entries {
            t.row(vec![
                perfy_model::sanitize::text(&e.image, perfy_model::sanitize::MAX_NAME),
                e.instances.to_string(),
                percent(e.cpu_time, top.total_cpu_time),
                format!("{:.2}", e.cpu_time as f64 / 1e7 / ticks),
                format::value(
                    Unit::Byte,
                    "proc.private",
                    1_048_576.0,
                    e.private_max as f64,
                ),
                format::value(Unit::Byte, "storage.io", 1.0, e.io_bytes as f64),
            ]);
        }
        out.push_str(&t.render());
        let listed_cpu: i64 = top.entries.iter().map(|e| e.cpu_time).sum();
        let listed_io: i64 = top.entries.iter().map(|e| e.io_bytes).sum();
        out.push_str(&format!(
            "not listed: {} other image(s) and the processes outside the stored top rows: {} of CPU, {} of I/O\n",
            top.more_images,
            percent(top.total_cpu_time - listed_cpu, top.total_cpu_time),
            format::value(Unit::Byte, "storage.io", 1.0, (top.total_io_bytes - listed_io) as f64),
        ));
    }
    if !top.corrupt.is_empty() {
        out.push_str(&format!(
            "note: {} process block(s) failed to decode and were skipped\n",
            top.corrupt.len()
        ));
    }
    Ok(out)
}

fn target_label(met: Option<bool>) -> &'static str {
    match met {
        Some(true) => "met",
        Some(false) => "NOT met",
        None => "no data yet",
    }
}

pub fn render_stats(e: &Efficiency) -> String {
    let mb = |bytes: f64| format!("{:.2} MB", bytes / 1e6);
    let mut out = format!(
        "file {} ({} free)\n",
        mb(e.file_bytes as f64),
        mb(e.free_bytes as f64)
    );
    let mut t = Table::new(&[
        ("data", false),
        ("rows", true),
        ("bytes", true),
        ("samples", true),
        ("days", true),
        ("bytes/sample", true),
    ]);
    for (name, s, has_samples) in [
        ("raw chunks", &e.raw_chunks, true),
        ("raw ticks", &e.raw_ticks, true),
        ("process blocks", &e.proc_blocks, true),
        ("stage", &e.stage, false),
        ("1-min rollups", &e.l1, true),
        ("1-h rollups", &e.l2, true),
    ] {
        t.row(vec![
            name.to_owned(),
            s.rows.to_string(),
            s.bytes.to_string(),
            if has_samples {
                s.samples.to_string()
            } else {
                "-".to_owned()
            },
            s.days.to_string(),
            s.bytes_per_sample()
                .filter(|_| has_samples)
                .map_or_else(|| "-".to_owned(), |b| format!("{b:.3}")),
        ]);
    }
    out.push_str(&t.render());
    let [raw_target, day_target, year_target] = e.targets();
    out.push_str(&format!("valid raw samples: {}\n", e.raw_valid_samples));
    out.push_str(&format!(
        "raw bytes per sample (chunks and ticks): {} (target <= 1.0: {})\n",
        e.raw_bytes_per_sample()
            .map_or_else(|| "-".to_owned(), |b| format!("{b:.3}")),
        target_label(raw_target.1)
    ));
    out.push_str(&format!(
        "process rows: {} ({} B per row), {} instance(s), {} image name(s)\n",
        e.proc_blocks.samples,
        e.bytes_per_process_row()
            .map_or_else(|| "-".to_owned(), |b| format!("{b:.2}")),
        e.proc_instances,
        e.proc_images
    ));
    let mb = |v: Option<f64>| v.map_or_else(|| "-".to_owned(), |m| format!("{m:.2} MB"));
    out.push_str(&format!(
        "data per day: {} raw, {} processes, {} together (target <= 100 MB: {})\n",
        mb(e.raw_mb_per_day()),
        mb(e.proc_mb_per_day()),
        mb(e.day_mb()),
        target_label(day_target.1)
    ));
    out.push_str(&format!(
        "projected file after one year: {} (target <= 5 GB: {})\n",
        e.projected_year_file_bytes()
            .map_or_else(|| "-".to_owned(), |b| format!("{:.2} GB", b / 1e9)),
        target_label(year_target.1)
    ));
    out
}
