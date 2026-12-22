//! `perfy export --from <utc> --to <utc> [--metric <name>|<prefix>.*]... [--out <file>] [--no-redact]
//! [--pipe <name>]` (M10): the stored series of a window as CSV, one row per sample, for the M10 tools
//! (`cargo xtask compare-hwinfo`, `cargo xtask calibrate`) and spreadsheets.
//!
//! - Read over the UI pipe like the window (`QuerySeries` with one column per second), so it works for the
//!   reader of the installed service, whose database the user cannot open. Raw data only: the store keeps it 1, 7
//!   or 30 days, or forever, by the history size in Settings; an older window, or one longer than
//!   [`MAX_SECONDS`], is refused.
//! - Columns: `utc,metric,entity,source,unit,value,text`. `utc` is the second of the sample
//!   (`YYYY-MM-DDTHH:MM:SSZ`); `value` uses `.` as the decimal separator and no grouping, whatever the locale
//!   (ui.md: CSV export is invariant); `text` names the code of a `label.*` series (state, role, workload,
//!   reason, tags joined with `+`) and is empty otherwise. Values travel as `f32` on the wire, so a tag bitset
//!   with a bit at 2^24 or above and bits more than 24 places below it loses the low bits (LE-25: every second
//!   with a local-AI tag); for such a value the export asks the per-second Timeline of that hour of the request
//!   window once, after the window's series ([`TAG_SECONDS`], [`TagNames`]), whose runs name each second's tags
//!   exactly, and writes those names and the exact bitset ([`tag_names`]). The text ends in `+?` only when that
//!   answer is missing or does not give the stored value (an older service).
//! - Entities never carry identifiers ([`entity_text`]: a disk by model, never its serial number; a GPU by
//!   vendor and device id; an interface by its position in the catalogue, `net/0`, never any part of its GUID,
//!   which is stable per machine). Redaction is also on by default, as for reports ([`super::redact`]): the entity
//!   texts pass through it; `--no-redact` skips that pass.
//! - Requests go over one connection, each for at most [`CHUNK_SECONDS`] (2 h) and [`CHUNK_IDS`] (64) series, cut at
//!   every 2 h boundary of UTC ([`plan`]) so that none crosses one of the store's 4 h blocks (item 506: requests of
//!   one hour and 16 series decoded a compacted day up to 24 times per series). The rows of each request window are
//!   merged by second in catalogue order ([`merge`]) and written through a buffer of [`WRITE_BUFFER`], so memory stays
//!   bounded: 8 bytes per sample of one window, at most [`CHUNK_SECONDS`] samples per series ([`keep`]; about 26 MB
//!   for 450 series sampled every second), and one reply at a time (at most about 9.4 MB as received and 11 MB
//!   decoded, `the_largest_reply_fits_a_frame`).
//! - The service closes a connection that sent no request for 10 minutes (ipc.md §6.2), and the export sends none
//!   while it writes a window's rows, as long as the reader of its output takes them: the request that finds the
//!   connection closed is sent again once over a new one ([`Service`]); each request stands on its own.

use super::redact::Redactor;
use super::report::parse_utc;
use super::{endpoint, usage};
use crate::ui::source::pipe::{Endpoint, REQUEST_TIMEOUT};
use perfy_analyze::advice::date::utc_text;
use perfy_analyze::label::{LabelReason, State, Tag, Tags};
use perfy_analyze::mapper::{disk_model, gpu_device};
use perfy_analyze::record::Role;
use perfy_analyze::workload::Workload;
use perfy_ipc::client::{Client, ClientError};
use perfy_ipc::conn::ConnError;
use perfy_model::identity::{EntityKey, SeriesId};
use perfy_model::sanitize;
use perfy_model::time::Timestamp;
use perfy_wire::ui::{
    CatalogEntry, CatalogReply, ClientKind, Column, ErrorCode, Reply, Request, SeriesQuery, Tier,
};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::Write;
use std::process::ExitCode;

/// The longest window: one day.
pub const MAX_SECONDS: i64 = 86_400;
/// Seconds per request, at most: 7 200 columns of one second, within the wire's 8 192 (`MAX_QUERY_PX`).
pub const CHUNK_SECONDS: i64 = 7_200;
/// Series per request: the wire's most (`MAX_QUERY_IDS`). 64 series of 7 200 columns of 18 bytes make 8.3 MB, and
/// their gaps at most 1.1 MB more (1 024 of 17 bytes each): within the 16 MiB reply limit
/// (`the_largest_reply_fits_a_frame`).
pub const CHUNK_IDS: usize = perfy_wire::ui::MAX_QUERY_IDS;
/// Seconds of one per-second Timeline request for the tag names (LE-25), counted from the start of the request
/// window: its runs, at most 3 600, fit the reply's 4 096 (`MAX_RUNS`), so none is merged or left out.
pub const TAG_SECONDS: i64 = 3_600;
/// The CSV writer's buffer: 1 MiB.
pub const WRITE_BUFFER: usize = 1 << 20;
/// The CSV header.
pub const HEADER: &str = "utc,metric,entity,source,unit,value,text";

/// What the command line asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportArgs {
    pub from: Timestamp,
    pub to: Timestamp,
    /// Metric names, or prefixes written `<prefix>.*`; empty: every series.
    pub metrics: Vec<String>,
    pub out: Option<String>,
    pub redact: bool,
    pub pipe: Option<String>,
}

fn utc(option: &str, v: &str) -> Result<Timestamp, String> {
    parse_utc(v).ok_or_else(|| format!("{option} must be a UTC time like 2026-10-04T12:00:00Z"))
}

/// Parses the options; `--from` and `--to` are required, with `0 < to - from <= MAX_SECONDS`.
pub fn parse(args: &[String]) -> Result<ExportArgs, String> {
    let (mut from, mut to, mut out, mut pipe) = (None, None, None, None);
    let mut metrics = Vec::new();
    let mut redact = true;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = |what: &str| it.next().cloned().ok_or(format!("{what} needs a value"));
        match arg.as_str() {
            "--from" if from.is_none() => from = Some(utc("--from", &value("--from")?)?),
            "--to" if to.is_none() => to = Some(utc("--to", &value("--to")?)?),
            "--metric" => {
                let m = value("--metric")?;
                if !valid_pattern(&m) {
                    return Err(format!(
                        "--metric takes a metric name or a prefix ending in .*, not {:?}",
                        sanitize::text(&m, 80)
                    ));
                }
                metrics.push(m);
            }
            "--out" if out.is_none() => out = Some(value("--out")?),
            "--no-redact" if redact => redact = false,
            "--pipe" if pipe.is_none() => pipe = Some(value("--pipe")?),
            other => return Err(format!("unexpected argument {other:?}")),
        }
    }
    let from = from.ok_or("--from is required")?;
    let to = to.ok_or("--to is required")?;
    let span = to.micros_since(from) / 1_000_000;
    if span <= 0 {
        return Err("--to must be after --from".to_owned());
    }
    if span > MAX_SECONDS {
        return Err(format!(
            "the window is {span} s; at most {MAX_SECONDS} s (one day) per export"
        ));
    }
    Ok(ExportArgs {
        from,
        to,
        metrics,
        out,
        redact,
        pipe,
    })
}

/// A metric name or a `<prefix>.*` pattern: lowercase ASCII letters, digits, `_` and `.`, at most 64 bytes.
fn valid_pattern(p: &str) -> bool {
    let name = p.strip_suffix(".*").unwrap_or(p);
    !name.is_empty()
        && p.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.')
        && !name.starts_with('.')
        && !name.ends_with('.')
}

/// Whether `metric` is selected by `patterns` (every metric when there is none).
pub fn selects(patterns: &[String], metric: &str) -> bool {
    patterns.is_empty()
        || patterns.iter().any(|p| match p.strip_suffix(".*") {
            Some(prefix) => metric
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('.')),
            None => p == metric,
        })
}

/// The name of a stored label code, for the `text` column; `None` for other series.
pub fn label_text(metric: &str, value: f64) -> Option<String> {
    if !(value.is_finite() && value >= 0.0) {
        return None;
    }
    let code = value.round();
    let small = u8::try_from(code as u64).ok();
    match metric {
        "label.state" => small
            .and_then(State::from_code)
            .map(|s| s.name().to_owned()),
        "label.workload" => small
            .and_then(Workload::from_code)
            .map(|w| w.name().to_owned()),
        "label.reason" => small
            .and_then(LabelReason::from_code)
            .map(|r| r.name().to_owned()),
        "label.tags" => {
            let bits = code as u64;
            let mut names: Vec<&str> = Tags::from_bits(bits).iter().map(|t| t.name()).collect();
            // f32 keeps 24 significant bits: lower bits of a large bitset may be lost.
            if bits >= 1 << 24 {
                names.push("?");
            }
            Some(names.join("+"))
        }
        m if m.starts_with("label.role.") => small.and_then(Role::from_code).map(|r| {
            match r {
                Role::Off => "off",
                Role::On => "on",
                Role::Excluded => "excluded",
                Role::Dominant => "dominant",
            }
            .to_owned()
        }),
        _ => None,
    }
}

/// The smallest tag bitset an `f32` may not carry exactly: 2^24 (24 significant bits).
const TAGS_EXACT_BELOW: f64 = 16_777_216.0;

/// The tags of each labelled second of `[from, to)` by the service's names, keyed by the second since the UNIX
/// epoch, from the per-second Timeline (protocol 3): its runs group consecutive seconds with the same state, limiter,
/// workload, reason and tags, so a run's names are each of its seconds' (LE-25). `None` when the Timeline is not
/// answered, or may not be exact: runs merged or left out over its cap. A run whose list is at the cap of names is
/// skipped (it may be cut).
fn tag_names(
    ask: &mut dyn FnMut(Request) -> Result<Reply, String>,
    from: Timestamp,
    to: Timestamp,
) -> Option<BTreeMap<i64, Vec<String>>> {
    use perfy_wire::timeline::{MAX_TAGS, TimelinePer, TimelineRequest};
    let request = TimelineRequest {
        from,
        to,
        per: TimelinePer::Second,
        workload: None,
    };
    let Ok(Reply::Timeline(reply)) = ask(Request::Timeline(request)) else {
        return None;
    };
    // The note of merged runs in the words the collector writes (item 577, BC-3526).
    if reply.runs_left_out > 0
        || reply
            .notes
            .iter()
            .any(|n| perfy_wire::timeline::is_merged_runs_note(n.as_str()))
    {
        return None;
    }
    let mut out = BTreeMap::new();
    for run in reply.runs.iter().filter(|r| r.tags.len() < MAX_TAGS) {
        let names: Vec<String> = run.tags.iter().map(|t| t.as_str().to_owned()).collect();
        let first = run.from.micros().div_euclid(1_000_000);
        let end = run.to.micros().div_euclid(1_000_000);
        // A run lies within the asked range, at most an hour of seconds.
        for second in first..end.min(first.saturating_add(TAG_SECONDS)) {
            out.insert(second, names.clone());
        }
    }
    Some(out)
}

/// The exact bitset of tag `names` and its text, when every name is one this build knows and the bitset is the
/// stored value `v` as the wire carries it (the same `f32`); `None` otherwise, so that names of another second or
/// of a newer build never replace a value.
fn exact_tags(names: &[String], v: f32) -> Option<(u64, String)> {
    let mut tags = Tags::EMPTY;
    for n in names {
        let tag = Tag::all().iter().find(|t| t.name() == n.as_str())?;
        tags.insert(*tag);
    }
    let bits = tags.bits();
    // Both sides are the same rounding of one integer below 2^53 (u64 to f32 rounds to nearest, as the store's f64
    // to the wire's f32 does), so equality is the test.
    #[allow(clippy::float_cmp)]
    let same = (bits as f32) == v;
    same.then(|| {
        let shown: Vec<&str> = tags.iter().map(|t| t.name()).collect();
        (bits, shown.join("+"))
    })
}

/// A CSV text field (storage.md §12): a cell starting with `=`, `+`, `-`, `@`, TAB, CR or LF gets a `'` prefix,
/// so that no spreadsheet reads it as a formula (OWASP); then it is quoted (RFC 4180) when it holds a comma, a
/// quote or a line break. Numbers are written by [`value_text`] and never pass here.
pub fn field(s: &str) -> Cow<'_, str> {
    let s: Cow<'_, str> = if s.starts_with(['=', '+', '-', '@', '\t', '\r', '\n']) {
        Cow::Owned(format!("'{s}"))
    } else {
        Cow::Borrowed(s)
    };
    if s.contains([',', '"', '\r', '\n']) {
        Cow::Owned(format!("\"{}\"", s.replace('"', "\"\"")))
    } else {
        s
    }
}

/// A value in the invariant form: the shortest text that reads back as the same `f32`.
pub fn value_text(v: f32) -> String {
    format!("{v}")
}

/// One selected series, ready to print.
struct Selected {
    id: SeriesId,
    metric: String,
    /// The part of its rows between the time and the value, built once: `,<metric>,<entity>,<source>,<unit>,`.
    prefix: String,
    /// Whether its values are codes that [`label_text`] names (a `label.*` metric).
    labelled: bool,
}

/// The entity of a row, without identifiers, whatever the redaction: a GPU by vendor and device id
/// (`gpu/1002:7550`), a disk by model (`disk/<model>`, never its serial number), an interface by its position
/// among the catalogue's interfaces (`net/0`, from `adapters`, [`adapter_positions`]; `net` when it has none), never
/// any part of its GUID: even its first group is a stable per-machine token that the UUID redaction does not catch
/// (EXPORT-PRIVACY); other entities as stored (`cpu/pkg0/ccd1/core3/lp7`, `mem`, `sys`, ...).
pub fn entity_text(e: &EntityKey, adapters: &BTreeMap<String, usize>) -> String {
    match e.kind() {
        "gpu" => format!(
            "gpu/{}",
            gpu_device(e).unwrap_or_else(|| "unknown".to_owned())
        ),
        "disk" => format!(
            "disk/{}",
            disk_model(e).map_or_else(|| "unknown".to_owned(), |m| sanitize::text(&m, 40))
        ),
        "net" => adapters
            .get(e.as_str())
            .map_or_else(|| "net".to_owned(), |i| format!("net/{i}")),
        _ => e.as_str().to_owned(),
    }
}

/// The position of each interface (`net/{guid}`) of the catalogue `series`, in catalogue order of first
/// appearance, whatever `--metric` selects, so that one adapter keeps its position across the exports of one
/// machine.
pub fn adapter_positions(series: &[CatalogEntry]) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for e in series.iter().filter(|e| e.desc.key.entity.kind() == "net") {
        let next = out.len();
        out.entry(e.desc.key.entity.as_str().to_owned())
            .or_insert(next);
    }
    out
}

fn select(
    series: &[CatalogEntry],
    args: &ExportArgs,
    redactor: Option<&Redactor>,
) -> Vec<Selected> {
    // Two entities that read the same once shortened (two disks of one model) stay apart: `#2`, `#3`, ...
    let mut labels: BTreeMap<String, String> = BTreeMap::new();
    let mut taken: BTreeMap<String, u32> = BTreeMap::new();
    let adapters = adapter_positions(series);
    series
        .iter()
        .filter(|e| selects(&args.metrics, e.desc.key.metric.as_str()))
        .map(|e| {
            let raw = e.desc.key.entity.as_str().to_owned();
            let entity = labels
                .entry(raw)
                .or_insert_with(|| {
                    let text = entity_text(&e.desc.key.entity, &adapters);
                    let text = redactor.map_or(text.clone(), |r| r.apply(&text));
                    let n = taken.entry(text.clone()).or_insert(0);
                    *n += 1;
                    let text = if *n > 1 { format!("{text}#{n}") } else { text };
                    sanitize::text(&text, 128)
                })
                .clone();
            let metric = e.desc.key.metric.as_str();
            let source = sanitize::text(e.desc.key.source.as_str(), 64);
            Selected {
                id: e.id,
                metric: metric.to_owned(),
                prefix: format!(
                    ",{},{},{},{},",
                    field(metric),
                    field(&entity),
                    field(&source),
                    field(e.desc.unit.symbol())
                ),
                labelled: metric.starts_with("label."),
            }
        })
        .collect()
}

/// The time ranges of the requests for `[from, to)`, in seconds since the UNIX epoch and in time order: cut at every
/// multiple of [`CHUNK_SECONDS`], so that each lies within one 2 h slot of UTC, and so within one of the store's 4 h
/// blocks and one day.
pub fn plan(from: i64, to: i64) -> Vec<(i64, i64)> {
    let mut ranges = Vec::new();
    let mut start = from;
    while start < to {
        let next = start
            .div_euclid(CHUNK_SECONDS)
            .saturating_add(1)
            .saturating_mul(CHUNK_SECONDS);
        let end = next.min(to);
        if end <= start {
            break;
        }
        ranges.push((start, end));
        start = end;
    }
    ranges
}

/// Calls `row` for each sample of one request window, by second and then in catalogue order: `columns[at]` holds the
/// (second, value) pairs of series `at`, the seconds strictly increasing (the wire's order). A per-second merge: each
/// series' next pair is compared with the second being written, so nothing is sorted.
pub fn merge(
    columns: &[Vec<(u16, f32)>],
    mut row: impl FnMut(u16, usize, f32) -> Result<(), String>,
) -> Result<(), String> {
    let Some(last) = columns.iter().filter_map(|c| c.last()).map(|c| c.0).max() else {
        return Ok(());
    };
    let mut next = vec![0usize; columns.len()];
    for second in 0..=last {
        for (at, (series, k)) in columns.iter().zip(next.iter_mut()).enumerate() {
            if let Some(&(s, v)) = series.get(*k)
                && s == second
            {
                row(second, at, v)?;
                *k += 1;
            }
        }
    }
    Ok(())
}

/// The tag names of the per-second Timeline (LE-25), asked only for a tags value beyond the float's precision, once
/// per hour of the request window being written, counted from the window's start ([`TAG_SECONDS`]); the last range
/// asked is kept. A window's rows are written after all of its series were asked, so the Timeline is read after them,
/// and every second those rows label is in it, also at the live end of the store. R506-1 (BC-3344): hours counted
/// from `--from` ran into the next window; such an hour was asked while the earlier window's rows were written, and
/// a second labelled after it but before the later window's series read `+?`.
#[derive(Default)]
struct TagNames {
    /// The range asked last, `[from, to)` in seconds since the UNIX epoch.
    asked: Option<(i64, i64)>,
    names: Option<BTreeMap<i64, Vec<String>>>,
}

impl TagNames {
    /// The tag names of second `at` (since the UNIX epoch) of the request window `[start, end)`, from the Timeline of
    /// its hour of that window.
    fn of(
        &mut self,
        ask: &mut dyn FnMut(Request) -> Result<Reply, String>,
        (start, end): (i64, i64),
        at: i64,
    ) -> Option<&[String]> {
        let hour = at.saturating_sub(start).div_euclid(TAG_SECONDS);
        let from = start.saturating_add(hour.saturating_mul(TAG_SECONDS));
        let range = (from, from.saturating_add(TAG_SECONDS).min(end));
        if self.asked != Some(range) {
            self.names = tag_names(
                ask,
                Timestamp::from_secs(range.0),
                Timestamp::from_secs(range.1),
            );
            self.asked = Some(range);
        }
        self.names.as_ref()?.get(&at).map(Vec::as_slice)
    }
}

/// Keeps the (second, value) pairs of one series' `columns` in `series`, empty at the start of each request window,
/// with room for exactly that many: the vector lives across the windows of an export, so its capacity stays the
/// count of the largest window, at most [`CHUNK_SECONDS`] pairs (R506-6, BC-3345: grown by doubling, a first window of
/// 7 199 s left room for 14 398 pairs per series).
fn keep(series: &mut Vec<(u16, f32)>, columns: &[Column]) {
    series.reserve_exact(columns.len());
    series.extend(columns.iter().map(|c| (c.index, c.last)));
}

/// What an export wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Summary {
    pub series: usize,
    pub rows: u64,
}

/// Writes the CSV of `args` to `out`, asking `ask` for the catalogue and the series.
pub fn export(
    ask: &mut dyn FnMut(Request) -> Result<Reply, String>,
    args: &ExportArgs,
    redactor: Option<&Redactor>,
    out: &mut dyn Write,
) -> Result<Summary, String> {
    let catalog = match ask(Request::Catalog { epoch: 0 })? {
        Reply::Catalog(CatalogReply::Full { series, .. }) => series,
        Reply::Catalog(CatalogReply::Unchanged { .. }) => Vec::new(),
        _ => return Err("unexpected reply to the catalogue request".to_owned()),
    };
    let selected = select(&catalog, args, redactor);
    if selected.is_empty() {
        return Err("no series matches --metric".to_owned());
    }
    let io = |e: std::io::Error| format!("cannot write the CSV: {e}");
    writeln!(out, "{HEADER}").map_err(io)?;
    let mut summary = Summary {
        series: selected.len(),
        rows: 0,
    };
    let start = args.from.micros() / 1_000_000;
    let end = start.saturating_add(args.to.micros_since(args.from) / 1_000_000);
    // Each series' (second, value) pairs of the request window being written; kept across windows for their memory.
    let mut columns: Vec<Vec<(u16, f32)>> = vec![Vec::new(); selected.len()];
    let mut tags = TagNames::default();
    for (from_s, to_s) in plan(start, end) {
        let (from, to) = (Timestamp::from_secs(from_s), Timestamp::from_secs(to_s));
        let px =
            u16::try_from(to_s.saturating_sub(from_s)).map_err(|_| "chunk too long".to_owned())?;
        columns.iter_mut().for_each(Vec::clear);
        let mut answered = vec![false; selected.len()];
        for (part, group) in selected.chunks(CHUNK_IDS).enumerate() {
            let query = SeriesQuery {
                ids: group.iter().map(|s| s.id).collect(),
                from,
                to,
                px,
            };
            let data = match ask(Request::QuerySeries(query))? {
                Reply::SeriesData(d) => d,
                _ => return Err("unexpected reply to a series request".to_owned()),
            };
            if data.tier != Tier::Raw {
                return Err(
                    "this window has no raw data any more (the store keeps it as long as the history size in \
                     Settings says: 1, 7 or 30 days, or forever); export a newer window"
                        .to_owned(),
                );
            }
            for envelope in &data.series {
                let Some(index) = group.iter().position(|s| s.id == envelope.id) else {
                    return Err("the reply names a series that was not asked for".to_owned());
                };
                let at = part * CHUNK_IDS + index;
                // A series answered twice would break the order of its seconds that the merge relies on.
                match (columns.get_mut(at), answered.get_mut(at)) {
                    (Some(series), Some(seen)) if !*seen => {
                        *seen = true;
                        keep(series, &envelope.columns);
                    }
                    _ => return Err("the reply names a series twice".to_owned()),
                }
            }
        }
        // The time text of the second being written, made once per second.
        let mut stamp: Option<(u16, String)> = None;
        merge(&columns, |second, at, v| {
            let Some(s) = selected.get(at) else {
                return Err("the reply names a series that was not asked for".to_owned());
            };
            let t = from_s.saturating_add(i64::from(second));
            if stamp
                .as_ref()
                .is_none_or(|(at_second, _)| *at_second != second)
            {
                stamp = Some((second, utc_text(Timestamp::from_secs(t))));
            }
            let time = stamp.as_ref().map_or("", |(_, text)| text.as_str());
            out.write_all(time.as_bytes()).map_err(io)?;
            out.write_all(s.prefix.as_bytes()).map_err(io)?;
            if s.labelled {
                let mut value = value_text(v);
                let mut text = label_text(&s.metric, f64::from(v)).unwrap_or_default();
                if s.metric == "label.tags"
                    && f64::from(v) >= TAGS_EXACT_BELOW
                    && let Some((bits, shown)) = tags
                        .of(&mut *ask, (from_s, to_s), t)
                        .and_then(|n| exact_tags(n, v))
                {
                    value = bits.to_string();
                    text = shown;
                }
                writeln!(out, "{value},{}", field(&text)).map_err(io)?;
            } else {
                writeln!(out, "{v},").map_err(io)?;
            }
            summary.rows += 1;
            Ok(())
        })?;
    }
    out.flush().map_err(io)?;
    Ok(summary)
}

/// A client failure in display-safe words.
fn failure(e: ClientError) -> String {
    crate::ui::source::SourceError::from(e).to_string()
}

fn connect(endpoint: &Endpoint) -> Result<Client, String> {
    Client::connect(
        &endpoint.name,
        &endpoint.check,
        ClientKind::Cli,
        REQUEST_TIMEOUT,
    )
    .map_err(failure)
}

/// Whether `e` says that the service ended the connection: the pipe was closed or broken, or the service's last word
/// on it was an error for no request with the code `Timeout` ("idle for too long", which it sends before it closes).
fn ended(e: &ClientError) -> bool {
    match e {
        ClientError::Closed => true,
        ClientError::Conn(ConnError::Os(os)) => perfy_win::pipe::is_disconnect(os),
        ClientError::Server(r) => r.req_id.is_none() && r.code == ErrorCode::Timeout,
        _ => false,
    }
}

/// The export's connection to the service, opened again when the service closed it between two requests.
///
/// R506-2 (BC-3343): the service closes a connection without a request for 10 minutes (ipc.md §6.2, the collector's
/// `Limits::idle_timeout`), and the export sends none while it writes a window's rows. A reader of its output slower
/// than about 230 kB/s (a 2 h window of every series of the development PC is 139 MB of CSV) made the next request
/// fail, leaving a partial CSV. Each request stands on its own (a window's series, an hour's Timeline), so the request
/// that finds the connection ended is sent once more over a new connection; any other failure ends the export.
pub struct Service<'a> {
    endpoint: &'a Endpoint,
    client: Option<Client>,
}

impl<'a> Service<'a> {
    /// Connects to `endpoint`; the error is display-safe.
    pub fn connect(endpoint: &'a Endpoint) -> Result<Service<'a>, String> {
        Ok(Service {
            endpoint,
            client: Some(connect(endpoint)?),
        })
    }

    /// Sends `request` and waits for its answer, again over a new connection when the service had ended this one
    /// ([`ended`]). The error is display-safe.
    pub fn ask(&mut self, request: Request) -> Result<Reply, String> {
        let first = match self.client.as_mut() {
            Some(client) => client.request(request.clone(), REQUEST_TIMEOUT),
            None => Err(ClientError::Closed),
        };
        match first {
            Err(e) if ended(&e) => {
                // The ended connection is let go before the new one counts against the account's connections.
                self.client = None;
                let client = self.client.insert(connect(self.endpoint)?);
                client.request(request, REQUEST_TIMEOUT).map_err(failure)
            }
            answer => answer.map_err(failure),
        }
    }
}

pub fn main(args: &[String]) -> ExitCode {
    let args = match parse(args) {
        Ok(a) => a,
        Err(e) => return usage("export", &e),
    };
    let endpoint = match endpoint(args.pipe.as_deref()) {
        Ok(e) => e,
        Err(e) => return usage("export", &e),
    };
    let mut service = match Service::connect(&endpoint) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("perfy export: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut ask = |r: Request| service.ask(r);
    let redactor = args.redact.then(Redactor::from_env);
    let result = match &args.out {
        None => {
            let stdout = std::io::stdout();
            let mut w = std::io::BufWriter::with_capacity(WRITE_BUFFER, stdout.lock());
            export(&mut ask, &args, redactor.as_ref(), &mut w)
        }
        Some(path) => match perfy_win::outfile::create_new(path) {
            Ok(file) => write_or_remove(path, file, |w| {
                export(&mut ask, &args, redactor.as_ref(), w)
            }),
            Err(e) => Err(format!("cannot create {}: {e}", sanitize::text(path, 260))),
        },
    };
    match result {
        Ok(s) => {
            eprintln!(
                "perfy export: {} row(s) of {} series, {} to {}, redaction {}{}",
                s.rows,
                s.series,
                utc_text(args.from),
                utc_text(args.to),
                if args.redact { "on" } else { "off" },
                args.out
                    .as_deref()
                    .map(|p| format!(", written to {}", sanitize::text(p, 260)))
                    .unwrap_or_default()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("perfy export: {}", sanitize::text(&e, 512));
            ExitCode::FAILURE
        }
    }
}

/// Writes the export into `file`, new at `path`, and syncs it; on any error the partial file is deleted and the
/// error says so (item 447: a failure in a later chunk left the header and some rows, and a rerun with the same
/// `--out` was refused because the file existed).
fn write_or_remove<S>(
    path: &str,
    file: std::fs::File,
    write: impl FnOnce(&mut std::io::BufWriter<std::fs::File>) -> Result<S, String>,
) -> Result<S, String> {
    let mut w = std::io::BufWriter::with_capacity(WRITE_BUFFER, file);
    let result = write(&mut w).and_then(|s| {
        w.into_inner()
            .map_err(|e| e.to_string())
            .and_then(|f| f.sync_all().map_err(|e| e.to_string()))
            .map(|()| s)
    });
    result.map_err(|e| match std::fs::remove_file(path) {
        Ok(()) => format!("{e}; the partial file was deleted"),
        Err(r) => format!(
            "{e}; the partial file {} could not be deleted: {r}",
            sanitize::text(path, 260)
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Item 447: a failed export leaves no partial file, and says so; a finished one keeps its file.
    #[test]
    fn a_failed_export_deletes_its_partial_file() {
        let dir = perfy_testkit::TestDir::new("export-partial");
        let path = dir.join("out.csv");
        let path = path.to_str().expect("UTF-8");
        let file = std::fs::File::create(path).expect("create");
        let err = write_or_remove(path, file, |w| -> Result<(), String> {
            use std::io::Write as _;
            writeln!(w, "utc,metric").map_err(|e| e.to_string())?;
            Err("the service stopped".to_owned())
        })
        .expect_err("fails");
        assert_eq!(err, "the service stopped; the partial file was deleted");
        assert!(!std::path::Path::new(path).exists());
        let file = std::fs::File::create(path).expect("create");
        write_or_remove(path, file, |w| {
            use std::io::Write as _;
            writeln!(w, "utc,metric").map_err(|e| e.to_string())
        })
        .expect("written");
        assert_eq!(std::fs::read_to_string(path).expect("read"), "utc,metric\n");
    }

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn a_window_of_at_most_a_day_is_required_and_redaction_is_on_by_default() {
        let a = parse(&args(
            "--from 2026-10-05T12:00:00Z --to 2026-10-05T12:10:00Z --metric cpu.busy --metric label.* --out x.csv",
        ))
        .expect("valid");
        assert_eq!(a.to.micros_since(a.from), 600_000_000);
        assert_eq!(a.metrics, ["cpu.busy", "label.*"]);
        assert!(a.redact);
        assert_eq!(a.out.as_deref(), Some("x.csv"));
        let plain = parse(&args(
            "--no-redact --to 2026-10-06T12:00:00Z --from 2026-10-05T12:00:00Z",
        ))
        .expect("one day is allowed");
        assert!(!plain.redact);
        for bad in [
            "",
            "--from 2026-10-05T12:00:00Z",
            "--to 2026-10-05T12:00:00Z",
            "--from 2026-10-05T12:00:00Z --to 2026-10-05T12:00:00Z",
            "--from 2026-10-05T12:00:00Z --to 2026-10-05T11:00:00Z",
            "--from 2026-10-05T12:00:00Z --to 2026-10-06T12:00:01Z",
            "--from 2026-10-05T12:00:00Z --to 2026-10-05T13:00:00Z --metric CPU",
            "--from 2026-10-05T12:00:00Z --to 2026-10-05T13:00:00Z --metric *",
            "--from 2026-10-05T12:00:00Z --to 2026-10-05T13:00:00Z --metric cpu.",
            "--from 2026-10-05T12:00:00Z --to 2026-10-05T13:00:00Z --metric a,b",
            "--from 2026-10-05T12:00:00Z --to 2026-10-05T13:00:00Z --no-redact --no-redact",
            "--from soon --to 2026-10-05T13:00:00Z",
            "--from 2026-10-05T12:00:00Z --to 2026-10-05T13:00:00Z extra",
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn patterns_select_exact_names_and_dotted_prefixes() {
        let p = vec!["cpu.busy".to_owned(), "label.*".to_owned()];
        assert!(selects(&p, "cpu.busy"));
        assert!(!selects(&p, "cpu.busy.core"));
        assert!(selects(&p, "label.state"));
        assert!(selects(&p, "label.role.cpu_all"));
        assert!(!selects(&p, "labels.x"));
        assert!(!selects(&p, "gpu.util"));
        assert!(selects(&[], "anything"));
    }

    #[test]
    fn label_codes_are_named() {
        assert_eq!(label_text("label.state", 1.0).as_deref(), Some("IDLE"));
        assert_eq!(label_text("label.state", 4.0).as_deref(), Some("CAPPED"));
        assert_eq!(label_text("label.state", 99.0), None);
        assert_eq!(
            label_text("label.role.cpu_all", 3.0).as_deref(),
            Some("dominant")
        );
        assert_eq!(label_text("label.role.gpu", 0.0).as_deref(), Some("off"));
        assert_eq!(
            label_text("label.workload", f64::from(Workload::Build.code())).as_deref(),
            Some("BUILD")
        );
        // ppt_limit (bit 0) and thread_pool (bit 7).
        assert_eq!(
            label_text("label.tags", 129.0).as_deref(),
            Some("ppt_limit+thread_pool")
        );
        assert_eq!(label_text("label.tags", 0.0).as_deref(), Some(""));
        // smr_cliff (bit 24): the low bits of such a value are not known through f32.
        assert_eq!(
            label_text("label.tags", 16_777_216.0).as_deref(),
            Some("smr_cliff+?")
        );
        assert_eq!(label_text("cpu.busy", 1.0), None);
        assert_eq!(label_text("label.state", f64::NAN), None);
        assert_eq!(label_text("label.state", -1.0), None);
    }

    #[test]
    fn entities_carry_no_serial_number_or_device_instance() {
        let none = BTreeMap::new();
        let disk = EntityKey::disk("WDC WD80EAAZ-00BXBB0", "ZR1ABCDE").expect("disk");
        assert_eq!(entity_text(&disk, &none), "disk/WDC WD80EAAZ-00BXBB0");
        let gpu = EntityKey::gpu(r"PCI\VEN_1002&DEV_7550&SUBSYS_12345678&REV_C0\4&1A2B3C4D&0&0019")
            .expect("gpu");
        assert_eq!(entity_text(&gpu, &none), "gpu/1002:7550");
        let net = EntityKey::net("{1a2b3c4d-0000-1111-2222-333344445555}").expect("net");
        assert_eq!(entity_text(&net, &none), "net");
        let adapters = BTreeMap::from([(net.as_str().to_owned(), 1)]);
        assert_eq!(entity_text(&net, &adapters), "net/1");
        assert_eq!(
            entity_text(&EntityKey::cpu_logical(0, 1, 3, 7), &none),
            "cpu/pkg0/ccd1/core3/lp7"
        );
        assert_eq!(entity_text(&EntityKey::memory(), &none), "mem");
    }

    /// The fixture's interface GUIDs, each group distinct from the other's and from every other fixture value.
    const GUIDS: [&str; 2] = [
        "{9f8e7d6c-5b4a-4321-8fed-cba987654321}",
        "{a1b2c3d4-e5f6-4789-9abc-def012345678}",
    ];

    /// A service whose catalogue holds `net.rx` and `net.tx` of each interface of [`GUIDS`] (in that order, the
    /// second adapter first for `net.tx`), each with one sample at second 3 of the window.
    fn net_service() -> impl FnMut(Request) -> Result<Reply, String> {
        use perfy_model::identity::{MetricName, SeriesDesc, SeriesKey, SeriesKind, SourceName};
        use perfy_model::units::{Resolution, Unit};
        use perfy_wire::ui::{Column, SeriesData, SeriesEnvelope};
        let keys = [("net.rx", 0), ("net.rx", 1), ("net.tx", 1), ("net.tx", 0)];
        let series: Vec<CatalogEntry> = keys
            .iter()
            .zip(1u32..)
            .map(|(&(metric, adapter), id)| CatalogEntry {
                id: SeriesId(id),
                desc: SeriesDesc {
                    key: SeriesKey {
                        metric: MetricName::new(metric).expect("metric"),
                        entity: EntityKey::net(GUIDS[adapter]).expect("net"),
                        source: SourceName::new("iphlp").expect("source"),
                    },
                    unit: Unit::BytePerSecond,
                    kind: SeriesKind::Gauge,
                    resolution: Resolution::new(1024.0).expect("resolution"),
                    counter_bits: None,
                },
            })
            .collect();
        move |r: Request| match r {
            Request::Catalog { .. } => Ok(Reply::Catalog(CatalogReply::Full {
                epoch: 1,
                series: series.clone(),
            })),
            Request::QuerySeries(q) => Ok(Reply::SeriesData(SeriesData {
                tier: Tier::Raw,
                series: q
                    .ids
                    .iter()
                    .map(|&id| SeriesEnvelope {
                        id,
                        columns: vec![Column {
                            index: 3,
                            first: 2048.0,
                            min: 2048.0,
                            max: 2048.0,
                            last: 2048.0,
                        }],
                        gaps: Vec::new(),
                    })
                    .collect(),
            })),
            _ => Err("not answered".to_owned()),
        }
    }

    /// EXPORT-PRIVACY (BC-19): an interface was exported as the first group of its GUID (`net/{1a2b3c4d...}`), a
    /// stable per-machine token that the UUID redaction does not catch, with or without `--no-redact`. Now each
    /// interface is its position in the catalogue, and no group of its GUID appears in either mode.
    #[test]
    fn an_export_carries_no_part_of_an_interface_guid() {
        let a = parse(&args(
            "--from 2026-10-16T09:52:00Z --to 2026-10-16T09:53:00Z --metric net.tx --metric net.rx",
        ))
        .expect("valid");
        let redactor = Redactor::new(None, None, &[]);
        for redact in [Some(&redactor), None] {
            let mut out = Vec::new();
            export(&mut net_service(), &a, redact, &mut out).expect("export");
            let csv = String::from_utf8(out).expect("UTF-8").to_ascii_lowercase();
            for group in GUIDS
                .iter()
                .flat_map(|g| g.trim_matches(['{', '}']).split('-'))
            {
                assert!(!csv.contains(group), "{group} in {csv}");
            }
            let entities: Vec<&str> = csv
                .lines()
                .skip(1)
                .filter_map(|l| l.split(',').nth(2))
                .collect();
            assert_eq!(entities, ["net/0", "net/1", "net/1", "net/0"], "{csv}");
        }
    }

    #[test]
    fn fields_are_quoted_only_when_needed_and_values_are_invariant() {
        assert_eq!(field("cpu/pkg0"), "cpu/pkg0");
        assert_eq!(field("a,b"), "\"a,b\"");
        assert_eq!(field("say \"x\""), "\"say \"\"x\"\"\"");
        for formula in ["=1+1", "+1", "-1", "@SUM(A1)", "\tx", "\rx"] {
            assert!(
                field(formula).trim_start_matches('"').starts_with('\''),
                "{formula:?}"
            );
        }
        assert_eq!(field("=a,b"), "\"'=a,b\"");
        assert_eq!(field("ppt_limit+thread_pool"), "ppt_limit+thread_pool");
        assert_eq!(value_text(45.25), "45.25");
        assert_eq!(value_text(0.1), "0.1");
        assert_eq!(value_text(1.5e9), "1500000000");
        assert_eq!(value_text(-3.0), "-3");
    }

    /// A service with one `label.tags` series whose second 5 of the window holds `bits` (as `f32`, the wire's type);
    /// `timeline`: whether it answers the per-second Timeline (an older service does not), naming `names` as that
    /// second's tags.
    fn tags_service(
        bits: u64,
        names: &[&str],
        timeline: bool,
    ) -> impl FnMut(Request) -> Result<Reply, String> {
        use perfy_model::identity::{MetricName, SeriesDesc, SeriesKey, SeriesKind, SourceName};
        use perfy_model::units::{Resolution, Unit};
        use perfy_wire::timeline::{LabelState, Name, TimelineReply, TimelineRun};
        use perfy_wire::ui::{Column, SeriesData, SeriesEnvelope};
        let names: Vec<Name> = names.iter().filter_map(|n| Name::cut(n)).collect();
        move |r: Request| match r {
            Request::Catalog { .. } => Ok(Reply::Catalog(CatalogReply::Full {
                epoch: 1,
                series: vec![CatalogEntry {
                    id: SeriesId(1),
                    desc: SeriesDesc {
                        key: SeriesKey {
                            metric: MetricName::new("label.tags").expect("metric"),
                            entity: EntityKey::system(),
                            source: SourceName::new("analytics").expect("source"),
                        },
                        unit: Unit::Count,
                        kind: SeriesKind::State,
                        resolution: Resolution::new(1.0).expect("resolution"),
                        counter_bits: None,
                    },
                }],
            })),
            Request::QuerySeries(q) => {
                let v = bits as f32;
                Ok(Reply::SeriesData(SeriesData {
                    tier: Tier::Raw,
                    series: vec![SeriesEnvelope {
                        id: q.ids.first().copied().unwrap_or(SeriesId(1)),
                        columns: vec![Column {
                            index: 5,
                            first: v,
                            min: v,
                            max: v,
                            last: v,
                        }],
                        gaps: Vec::new(),
                    }],
                }))
            }
            Request::Timeline(t) if timeline => {
                let at = Timestamp::from_micros(t.from.micros() + 5_000_000);
                Ok(Reply::Timeline(Box::new(TimelineReply {
                    from: t.from,
                    to: t.to,
                    per: t.per,
                    workload: None,
                    runs: vec![TimelineRun {
                        from: at,
                        to: Timestamp::from_micros(at.micros() + 1_000_000),
                        seconds: 1,
                        state: LabelState::Unconstrained,
                        limiter: None,
                        also_on: Vec::new(),
                        workload: Some(7),
                        confidence: None,
                        reason: None,
                        tags: names.clone(),
                    }],
                    runs_left_out: 0,
                    episodes: Vec::new(),
                    episodes_left_out: 0,
                    sessions: Vec::new(),
                    sessions_left_out: 0,
                    events: Vec::new(),
                    notes: Vec::new(),
                })))
            }
            _ => Err("not answered".to_owned()),
        }
    }

    /// The CSV rows of an export of `ask` over 2026-10-16T09:52:00Z to 09:53:00Z, without the header.
    fn export_rows(ask: &mut dyn FnMut(Request) -> Result<Reply, String>) -> Vec<String> {
        let a = parse(&args(
            "--from 2026-10-16T09:52:00Z --to 2026-10-16T09:53:00Z --metric label.tags",
        ))
        .expect("valid");
        let mut out = Vec::new();
        export(ask, &a, None, &mut out).expect("export");
        String::from_utf8(out)
            .expect("UTF-8")
            .lines()
            .skip(1)
            .map(str::to_owned)
            .collect()
    }

    /// LE-25: values travel as `f32` (24 significant bits), so a second with a local-AI tag (bit 31 and above) lost
    /// its low tags and read "offload+vram_taken+?". The export takes such a second's tags from the per-second
    /// Timeline, whose names are exact, and writes them and the exact bitset; without a Timeline answer, or with names
    /// that do not give the stored value, it keeps the `f32` decoding and its "?".
    #[test]
    fn tags_above_the_float_precision_are_exported_exactly() {
        use perfy_analyze::label::{Tag, Tags};
        let mut tags = Tags::EMPTY;
        for t in [Tag::BgSpinner, Tag::Offload, Tag::VramTaken] {
            tags.insert(t);
        }
        let bits = tags.bits();
        assert_ne!((bits as f32) as u64, bits, "the float loses a bit");
        let names = ["bg_spinner", "offload", "vram_taken"];
        let rows = export_rows(&mut tags_service(bits, &names, true));
        assert_eq!(
            rows,
            [format!(
                "2026-10-16T09:52:05Z,label.tags,sys,analytics,count,{bits},bg_spinner+offload+vram_taken"
            )]
        );
        let older = export_rows(&mut tags_service(bits, &names, false));
        assert_eq!(older.len(), 1);
        assert!(older[0].ends_with(",offload+vram_taken+?"), "{older:?}");
        let other = export_rows(&mut tags_service(bits, &["power"], true));
        assert!(other[0].ends_with(",offload+vram_taken+?"), "{other:?}");
        // A value within the float's precision is exact without asking.
        let small = Tags::from_bits(1 << 16 | 1 << 8).bits();
        let rows = export_rows(&mut tags_service(small, &[], false));
        assert!(rows[0].ends_with(",bg_spinner+power"), "{rows:?}");
    }

    /// Item 577 (BC-3526): a per-second Timeline whose notes carry the merged-runs note (as the collector writes it)
    /// does not give exact names: the export keeps the `f32` decoding and its "?". This ties the wording of the note
    /// on both sides; it is not a fix of a defect a real reply showed: the export asks Timelines of at most 3600
    /// runs, never merged, and a merged reply also has `runs_left_out > 0`, which `tag_names` refuses first. The
    /// reply here (the note with no run left out) is one the collector does not send; the collector's side is
    /// `timeline_wire` `runs_merged_over_the_cap_carry_the_note_perfy_export_finds`.
    #[test]
    fn the_tags_of_merged_runs_are_not_taken_as_exact() {
        use perfy_analyze::label::{Tag, Tags};
        let mut tags = Tags::EMPTY;
        for t in [Tag::BgSpinner, Tag::Offload, Tag::VramTaken] {
            tags.insert(t);
        }
        let mut service = tags_service(tags.bits(), &["bg_spinner", "offload", "vram_taken"], true);
        let mut merged = move |r: Request| match service(r) {
            Ok(Reply::Timeline(mut t)) => {
                t.notes.push(perfy_wire::advice::Line::cut(
                    &perfy_wire::timeline::merged_runs_note(6000, "2 s", 3050),
                ));
                Ok(Reply::Timeline(t))
            }
            other => other,
        };
        let rows = export_rows(&mut merged);
        assert!(
            rows.len() == 1 && rows[0].ends_with(",offload+vram_taken+?"),
            "{rows:?}"
        );
    }

    /// One stored series of a [`store_service`]: its metric, entity, source and unit, and its samples by second since
    /// the UNIX epoch, each with the tag names that the Timeline gives for that second (`label.tags` only).
    struct Stored {
        metric: String,
        entity: EntityKey,
        source: &'static str,
        unit: perfy_model::units::Unit,
        samples: BTreeMap<i64, (f32, Vec<&'static str>)>,
    }

    impl Stored {
        fn new(metric: &str, samples: &[(i64, f32)]) -> Stored {
            Stored {
                metric: metric.to_owned(),
                entity: EntityKey::system(),
                source: "pdh",
                unit: perfy_model::units::Unit::Count,
                samples: samples
                    .iter()
                    .map(|&(at, v)| (at, (v, Vec::new())))
                    .collect(),
            }
        }
    }

    /// A service over `stored`: the catalogue in that order (ids from 1), `QuerySeries` answered with one column per
    /// second for the samples inside the request (a request of another width is refused), and the per-second Timeline
    /// with a run of one second per `label.tags` sample, naming its tags. Each request is noted in `asked`.
    fn store_service<'a>(
        stored: &'a [Stored],
        asked: &'a std::cell::RefCell<Vec<Request>>,
    ) -> impl FnMut(Request) -> Result<Reply, String> + 'a {
        use perfy_model::identity::{MetricName, SeriesDesc, SeriesKey, SeriesKind, SourceName};
        use perfy_model::units::Resolution;
        use perfy_wire::timeline::{LabelState, Name, TimelineReply, TimelineRun};
        use perfy_wire::ui::{Column, SeriesData, SeriesEnvelope};
        let catalog: Vec<CatalogEntry> = stored
            .iter()
            .zip(1u32..)
            .map(|(s, id)| CatalogEntry {
                id: SeriesId(id),
                desc: SeriesDesc {
                    key: SeriesKey {
                        metric: MetricName::new(&s.metric).expect("metric"),
                        entity: s.entity.clone(),
                        source: SourceName::new(s.source).expect("source"),
                    },
                    unit: s.unit,
                    kind: SeriesKind::Gauge,
                    resolution: Resolution::new(1.0).expect("resolution"),
                    counter_bits: None,
                },
            })
            .collect();
        let secs = |t: Timestamp| t.micros().div_euclid(1_000_000);
        move |r: Request| {
            asked.borrow_mut().push(r.clone());
            match r {
                Request::Catalog { .. } => Ok(Reply::Catalog(CatalogReply::Full {
                    epoch: 1,
                    series: catalog.clone(),
                })),
                Request::QuerySeries(q) => {
                    let (from, to) = (secs(q.from), secs(q.to));
                    if i64::from(q.px) != to - from {
                        return Err("not one column per second".to_owned());
                    }
                    let series = q
                        .ids
                        .iter()
                        .map(|&id| SeriesEnvelope {
                            id,
                            columns: stored[id.0 as usize - 1]
                                .samples
                                .range(from..to)
                                .map(|(&at, &(v, _))| Column {
                                    index: u16::try_from(at - from).expect("a column"),
                                    first: v,
                                    min: v,
                                    max: v,
                                    last: v,
                                })
                                .collect(),
                            gaps: Vec::new(),
                        })
                        .collect();
                    Ok(Reply::SeriesData(SeriesData {
                        tier: Tier::Raw,
                        series,
                    }))
                }
                Request::Timeline(t) => {
                    let runs = stored
                        .iter()
                        .filter(|s| s.metric == "label.tags")
                        .flat_map(|s| s.samples.range(secs(t.from)..secs(t.to)))
                        .map(|(&at, (_, names))| TimelineRun {
                            from: Timestamp::from_secs(at),
                            to: Timestamp::from_secs(at + 1),
                            seconds: 1,
                            state: LabelState::Unconstrained,
                            limiter: None,
                            also_on: Vec::new(),
                            workload: None,
                            confidence: None,
                            reason: None,
                            tags: names.iter().filter_map(|n| Name::cut(n)).collect(),
                        })
                        .collect();
                    Ok(Reply::Timeline(Box::new(TimelineReply {
                        from: t.from,
                        to: t.to,
                        per: t.per,
                        workload: None,
                        runs,
                        runs_left_out: 0,
                        episodes: Vec::new(),
                        episodes_left_out: 0,
                        sessions: Vec::new(),
                        sessions_left_out: 0,
                        events: Vec::new(),
                        notes: Vec::new(),
                    })))
                }
                _ => Err("not answered".to_owned()),
            }
        }
    }

    /// The export of `[from, to)` (seconds since the UNIX epoch) of every series, without redaction.
    fn window(from: i64, to: i64) -> ExportArgs {
        ExportArgs {
            from: Timestamp::from_secs(from),
            to: Timestamp::from_secs(to),
            metrics: Vec::new(),
            out: None,
            redact: false,
            pipe: None,
        }
    }

    /// 2026-12-19T00:00:00Z in seconds since the UNIX epoch.
    fn day() -> i64 {
        parse_utc("2026-12-19T00:00:00Z").expect("a day").micros() / 1_000_000
    }

    /// The export before item 506, the reference that the CSV of [`export`] equals byte for byte: requests of one hour
    /// counted from `--from` and of 16 series, the rows of each hour sorted by second and catalogue position, the tags
    /// of each hour from its Timeline, one `writeln!` per row. For catalogues whose entities read differently (no
    /// `#2`), without redaction or `--metric`.
    fn reference_export(
        ask: &mut dyn FnMut(Request) -> Result<Reply, String>,
        args: &ExportArgs,
    ) -> Vec<u8> {
        let Ok(Reply::Catalog(CatalogReply::Full { series, .. })) =
            ask(Request::Catalog { epoch: 0 })
        else {
            panic!("a catalogue");
        };
        let adapters = adapter_positions(&series);
        let texts: Vec<[String; 4]> = series
            .iter()
            .map(|e| {
                [
                    e.desc.key.metric.as_str().to_owned(),
                    sanitize::text(&entity_text(&e.desc.key.entity, &adapters), 128),
                    sanitize::text(e.desc.key.source.as_str(), 64),
                    e.desc.unit.symbol().to_owned(),
                ]
            })
            .collect();
        let mut out = Vec::new();
        writeln!(out, "{HEADER}").expect("written");
        let total = args.to.micros_since(args.from) / 1_000_000;
        let mut offset = 0;
        while offset < total {
            let seconds = 3_600.min(total - offset);
            let from = Timestamp::from_secs(args.from.micros() / 1_000_000 + offset);
            let to = Timestamp::from_secs(args.from.micros() / 1_000_000 + offset + seconds);
            let mut rows: Vec<(u16, usize, f32)> = Vec::new();
            for (part, group) in series.chunks(16).enumerate() {
                let query = SeriesQuery {
                    ids: group.iter().map(|e| e.id).collect(),
                    from,
                    to,
                    px: u16::try_from(seconds).expect("an hour"),
                };
                let Ok(Reply::SeriesData(data)) = ask(Request::QuerySeries(query)) else {
                    panic!("series data");
                };
                for envelope in &data.series {
                    let index = group
                        .iter()
                        .position(|e| e.id == envelope.id)
                        .expect("asked");
                    rows.extend(
                        envelope
                            .columns
                            .iter()
                            .map(|c| (c.index, part * 16 + index, c.last)),
                    );
                }
            }
            rows.sort_by_key(|&(second, at, _)| (second, at));
            let mut names: Option<Option<BTreeMap<i64, Vec<String>>>> = None;
            for (second, at, v) in rows {
                let [metric, entity, source, unit] = &texts[at];
                let t = Timestamp::from_secs(from.micros() / 1_000_000 + i64::from(second));
                let mut value = value_text(v);
                let mut text = label_text(metric, f64::from(v)).unwrap_or_default();
                if metric == "label.tags" && f64::from(v) >= TAGS_EXACT_BELOW {
                    let by_second = names.get_or_insert_with(|| tag_names(&mut *ask, from, to));
                    if let Some((bits, shown)) = by_second
                        .as_ref()
                        .and_then(|m| m.get(&t.micros().div_euclid(1_000_000)))
                        .and_then(|n| exact_tags(n, v))
                    {
                        value = bits.to_string();
                        text = shown;
                    }
                }
                writeln!(
                    out,
                    "{},{},{},{},{},{},{}",
                    utc_text(t),
                    field(metric),
                    field(entity),
                    field(source),
                    field(unit),
                    value,
                    field(&text)
                )
                .expect("written");
            }
            offset += seconds;
        }
        out
    }

    /// A random store and an export window over it: 1 to 150 series of plain, label and tags metrics, on entities and
    /// from sources whose texts `field` must change: a disk model with a comma and quotes (quoted), a source name that
    /// starts with `-` (valid, and given the formula prefix; R506-7: metric names and unit symbols cannot hold such
    /// characters, and an entity text starts with its kind); each series without samples, sparse (up to 30 samples
    /// anywhere near the window) or dense (every second of up to 10 minutes); tag sets below and beyond the float's 24
    /// bits; a window of 1 s to one day that starts at any second of a day.
    fn random_store(rng: &mut perfy_testkit::rng::Rng) -> (Vec<Stored>, ExportArgs) {
        let from = day() + rng.range_i64(0, 86_399);
        let span = if rng.chance(0.3) {
            86_400
        } else {
            rng.range_i64(1, 86_400)
        };
        let to = from + span;
        let entities = [
            EntityKey::system(),
            EntityKey::memory(),
            EntityKey::cpu_logical(0, 1, 3, 7),
            EntityKey::disk("Disk, \"Fast\" 1TB", "SN-1").expect("disk"),
            EntityKey::chip("=sum").expect("chip"),
        ];
        let mut tags_series = false;
        let n = rng.range_i64(1, 150);
        let stored = (0..n)
            .map(|i| {
                let metric = match rng.below(8) {
                    0 => "label.state".to_owned(),
                    1 => "label.role.cpu_all".to_owned(),
                    2 if !tags_series => {
                        tags_series = true;
                        "label.tags".to_owned()
                    }
                    _ => format!("m{i}.value"),
                };
                let value = |rng: &mut perfy_testkit::rng::Rng| -> (f32, Vec<&'static str>) {
                    match metric.as_str() {
                        "label.state" | "label.role.cpu_all" => (rng.below(6) as f32, Vec::new()),
                        "label.tags" => {
                            let mut tags = Tags::EMPTY;
                            let mut names = Vec::new();
                            for t in Tag::all() {
                                if rng.chance(0.2) {
                                    tags.insert(*t);
                                    names.push(t.name());
                                }
                            }
                            (tags.bits() as f32, names)
                        }
                        _ => {
                            let plain = [0.0, 0.1, 45.25, -3.0, 1.5e9, f32::MAX, f32::MIN_POSITIVE];
                            let v = if rng.chance(0.5) {
                                plain[rng.below(plain.len() as u64) as usize]
                            } else {
                                (rng.unit_f64() * 1e4 - 5e3) as f32
                            };
                            (v, Vec::new())
                        }
                    }
                };
                let mut samples = BTreeMap::new();
                match rng.below(3) {
                    0 => {}
                    1 => {
                        for _ in 0..rng.below(30) {
                            let at = rng.range_i64(from - 100, to + 100);
                            samples.insert(at, value(rng));
                        }
                    }
                    _ => {
                        let start = rng.range_i64(from - 60, to);
                        for at in start..start + rng.range_i64(1, 600) {
                            samples.insert(at, value(rng));
                        }
                    }
                }
                Stored {
                    entity: entities[rng.below(entities.len() as u64) as usize].clone(),
                    source: if rng.chance(0.5) { "pdh" } else { "-pdh" },
                    unit: perfy_model::units::Unit::Ratio,
                    metric,
                    samples,
                }
            })
            .collect();
        (stored, window(from, to))
    }

    /// Item 506: the CSV of requests of 2 h and 64 series merged by second equals, byte for byte, the CSV of the export
    /// before it (requests of one hour and 16 series, the rows of each sorted), over random catalogues and windows.
    #[test]
    fn the_csv_equals_the_one_of_hourly_requests_of_16_series() {
        perfy_testkit::prop::check("export-shape", 40, |rng, _| {
            let (stored, args) = random_store(rng);
            let asked = std::cell::RefCell::new(Vec::new());
            let mut csv = Vec::new();
            export(&mut store_service(&stored, &asked), &args, None, &mut csv)?;
            let reference = reference_export(&mut store_service(&stored, &asked), &args);
            if csv == reference {
                return Ok(());
            }
            let at = csv
                .iter()
                .zip(&reference)
                .position(|(a, b)| a != b)
                .unwrap_or(csv.len().min(reference.len()));
            let around = |b: &[u8]| {
                String::from_utf8_lossy(
                    &b[at.saturating_sub(120).min(b.len())..(at + 60).min(b.len())],
                )
                .into_owned()
            };
            Err(format!(
                "the CSVs differ at byte {at} ({} and {} bytes): {:?} against {:?}",
                csv.len(),
                reference.len(),
                around(&csv),
                around(&reference)
            ))
        });
    }

    /// Item 506: the requests of a window are cut at every 2 h boundary of UTC: a window that starts and ends between
    /// boundaries gives a short first and last request, a whole day twelve of 2 h, a window inside one slot one
    /// request, an empty window none.
    #[test]
    fn the_requests_cover_at_most_two_hours_cut_at_utc_boundaries() {
        let at = |minutes: i64| day() + minutes * 60;
        assert_eq!(
            (
                plan(at(90), at(555)),
                plan(day(), day() + 86_400).len(),
                plan(at(135), at(180)),
                plan(at(60), at(60))
            ),
            (
                vec![
                    (at(90), at(120)),
                    (at(120), at(240)),
                    (at(240), at(360)),
                    (at(360), at(480)),
                    (at(480), at(555))
                ],
                12,
                vec![(at(135), at(180))],
                Vec::new()
            )
        );
    }

    /// Item 506: a day of 130 series is asked in 36 requests (672 of 16 series and one hour were asked for 448 series
    /// before): 12 windows of 2 h, each in groups of 64, 64 and 2 series.
    #[test]
    fn more_than_64_series_are_asked_in_groups_of_64_over_two_hours() {
        let stored: Vec<Stored> = (0..130)
            .map(|i| Stored::new(&format!("m{i}.value"), &[(day() + i, 1.0)]))
            .collect();
        let asked = std::cell::RefCell::new(Vec::new());
        let mut csv = Vec::new();
        export(
            &mut store_service(&stored, &asked),
            &window(day(), day() + 86_400),
            None,
            &mut csv,
        )
        .expect("export");
        let shapes: Vec<(usize, i64)> = asked
            .borrow()
            .iter()
            .filter_map(|r| match r {
                Request::QuerySeries(q) => {
                    Some((q.ids.len(), q.to.micros_since(q.from) / 1_000_000))
                }
                _ => None,
            })
            .collect();
        assert_eq!(shapes, [(64, 7_200), (64, 7_200), (2, 7_200)].repeat(12));
    }

    /// Item 506: a series without samples in the window writes no row, and the rows of the others keep their order
    /// (by second, then catalogue order).
    #[test]
    fn an_empty_series_writes_no_row_and_the_others_keep_their_order() {
        let t = day() + 600;
        let stored = [
            Stored::new("cpu.busy", &[(t + 1, 2.0), (t, 1.0)]),
            Stored::new("mem.used", &[]),
            Stored::new("gpu.util", &[(t, 0.5)]),
        ];
        let asked = std::cell::RefCell::new(Vec::new());
        let mut csv = Vec::new();
        export(
            &mut store_service(&stored, &asked),
            &window(t, t + 60),
            None,
            &mut csv,
        )
        .expect("export");
        assert_eq!(
            String::from_utf8(csv).expect("UTF-8"),
            "utc,metric,entity,source,unit,value,text\n\
             2026-12-19T00:10:00Z,cpu.busy,sys,pdh,count,1,\n\
             2026-12-19T00:10:00Z,gpu.util,sys,pdh,count,0.5,\n\
             2026-12-19T00:10:01Z,cpu.busy,sys,pdh,count,2,\n"
        );
    }

    /// Item 506: a request that fails ends the export with its reason, and nothing more is asked.
    #[test]
    fn a_failed_request_ends_the_export() {
        let stored: Vec<Stored> = (0..70)
            .map(|i| Stored::new(&format!("m{i}.value"), &[(day() + i, 1.0)]))
            .collect();
        let asked = std::cell::RefCell::new(Vec::new());
        let mut service = store_service(&stored, &asked);
        let mut calls = 0;
        let mut failing = |r: Request| {
            calls += 1;
            if calls == 3 {
                Err("the service stopped".to_owned())
            } else {
                service(r)
            }
        };
        let mut csv = Vec::new();
        let result = export(&mut failing, &window(day(), day() + 86_400), None, &mut csv);
        assert_eq!(
            (result, asked.borrow().len()),
            (Err("the service stopped".to_owned()), 2)
        );
    }

    /// The tags bitset of a second with the local-AI tags of bits 31 and 35 and the tag of bit 8, 27 places below the
    /// highest, which the wire's `f32` loses (LE-25), and the tag names that the Timeline gives for it.
    fn ai_tags() -> (u64, Vec<&'static str>) {
        let mut tags = Tags::EMPTY;
        for t in [Tag::BgSpinner, Tag::Offload, Tag::VramTaken] {
            tags.insert(t);
        }
        (tags.bits(), vec!["bg_spinner", "offload", "vram_taken"])
    }

    /// Item 506 (LE-25): the Timeline is asked once per hour of each request window that has a tags value beyond the
    /// float's precision, counted from the window's start and never more than an hour (its 4 096 runs then hold every
    /// second), after the window's series (R506-1).
    #[test]
    fn the_tags_are_asked_per_hour_of_each_window_after_its_series() {
        let (bits, names) = ai_tags();
        // 09:52 to 12:22 UTC: windows of 8 min, 2 h and 22 min.
        let from = day() + 9 * 3600 + 52 * 60;
        let mut stored = Stored::new("label.tags", &[]);
        for at in [
            from + 10,
            from + 20,
            from + 3_700,
            from + 7_300,
            from + 8_000,
        ] {
            stored.samples.insert(at, (bits as f32, names.clone()));
        }
        let stored = [stored];
        let asked = std::cell::RefCell::new(Vec::new());
        let mut csv = Vec::new();
        export(
            &mut store_service(&stored, &asked),
            &window(from, from + 9_000),
            None,
            &mut csv,
        )
        .expect("export");
        let at = |t: Timestamp| t.micros() / 1_000_000 - from;
        let requests: Vec<(&str, i64, i64)> = asked
            .borrow()
            .iter()
            .filter_map(|r| match r {
                Request::QuerySeries(q) => Some(("series", at(q.from), at(q.to))),
                Request::Timeline(t) => Some(("tags", at(t.from), at(t.to))),
                _ => None,
            })
            .collect();
        let exact = String::from_utf8(csv)
            .expect("UTF-8")
            .lines()
            .skip(1)
            .filter(|l| l.ends_with(&format!(",{bits},bg_spinner+offload+vram_taken")))
            .count();
        assert_eq!(
            (requests, exact),
            (
                vec![
                    ("series", 0, 480),
                    ("tags", 0, 480),
                    ("series", 480, 7_680),
                    ("tags", 480, 4_080),
                    ("tags", 4_080, 7_680),
                    ("series", 7_680, 9_000),
                    ("tags", 7_680, 9_000)
                ],
                5
            )
        );
    }

    /// `service` as a store whose live end moves on by one second before each request, from `now` (seconds since the
    /// UNIX epoch): a reply holds only the samples and the Timeline runs of the seconds before it, as the collector
    /// stores a new second each second while an export runs.
    fn live<'a>(
        mut service: impl FnMut(Request) -> Result<Reply, String> + 'a,
        mut now: i64,
    ) -> impl FnMut(Request) -> Result<Reply, String> + 'a {
        move |r: Request| {
            now += 1;
            let from = match &r {
                Request::QuerySeries(q) => q.from.micros().div_euclid(1_000_000),
                _ => 0,
            };
            Ok(match service(r)? {
                Reply::SeriesData(mut d) => {
                    for s in &mut d.series {
                        s.columns.retain(|c| from + i64::from(c.index) < now);
                    }
                    Reply::SeriesData(d)
                }
                Reply::Timeline(mut t) => {
                    t.runs
                        .retain(|run| run.from.micros().div_euclid(1_000_000) < now);
                    Reply::Timeline(t)
                }
                other => other,
            })
        }
    }

    /// R506-1 (BC-3344, LE-25): the hours of the tag names were counted from `--from`, so the hour from 01:30 to 02:30
    /// ran into the window that starts at 02:00. It was asked while the rows of 01:30 to 02:00 were written, before the
    /// series of 02:00 to 02:30; at the store's live end the second stored between the two requests was in those
    /// series but not in the Timeline, and read `+?`. Each window now asks its own hours after its series: every
    /// labelled second keeps its exact tags.
    #[test]
    fn a_second_labelled_between_two_requests_keeps_its_exact_tags() {
        let (bits, names) = ai_tags();
        let (from, to) = (day() + 5_400, day() + 9_000);
        let mut stored = Stored::new("label.tags", &[]);
        for at in from..to {
            stored.samples.insert(at, (bits as f32, names.clone()));
        }
        let stored = [stored];
        let asked = std::cell::RefCell::new(Vec::new());
        let mut csv = Vec::new();
        export(
            &mut live(store_service(&stored, &asked), to - 10),
            &window(from, to),
            None,
            &mut csv,
        )
        .expect("export");
        let csv = String::from_utf8(csv).expect("UTF-8");
        let exact = format!(",{bits},bg_spinner+offload+vram_taken");
        let (rows, inexact): (Vec<&str>, Vec<&str>) =
            csv.lines().skip(1).partition(|l| l.ends_with(&exact));
        // The window of 02:00 to 02:30 is read when the store holds the seconds before 02:29:54.
        assert_eq!((rows.len(), inexact), (1_800 + 1_794, Vec::<&str>::new()));
    }

    /// Item 506 (R506-4): the merge takes each series' seconds in order, so a reply that names a series twice (its
    /// seconds would be written out of order or dropped) is refused.
    #[test]
    fn a_reply_that_names_a_series_twice_is_refused() {
        let stored = [
            Stored::new("cpu.busy", &[(day() + 1, 1.0)]),
            Stored::new("gpu.util", &[(day() + 2, 2.0)]),
        ];
        let asked = std::cell::RefCell::new(Vec::new());
        let mut service = store_service(&stored, &asked);
        let mut twice = |r: Request| match service(r)? {
            Reply::SeriesData(mut d) => {
                if let Some(first) = d.series.first().cloned() {
                    d.series.push(first);
                }
                Ok(Reply::SeriesData(d))
            }
            other => Ok(other),
        };
        let mut csv = Vec::new();
        assert_eq!(
            export(&mut twice, &window(day(), day() + 60), None, &mut csv),
            Err("the reply names a series twice".to_owned())
        );
    }

    /// R506-6 (BC-3345): a series' pairs live in one vector across the windows of an export; with room for exactly
    /// each window's count, it holds at most one window of pairs after a first window of 7 199 s, a full one and a
    /// shorter one (grown by doubling, it kept room for 14 398).
    #[test]
    fn a_series_keeps_room_for_one_window_of_pairs() {
        let columns = |n: u16| -> Vec<Column> {
            (0..n)
                .map(|index| Column {
                    index,
                    first: 1.0,
                    min: 1.0,
                    max: 1.0,
                    last: 1.0,
                })
                .collect()
        };
        let mut series = Vec::new();
        for n in [7_199, 7_200, 3_600] {
            series.clear();
            keep(&mut series, &columns(n));
        }
        let most = usize::try_from(CHUNK_SECONDS).expect("a width");
        assert!(
            series.capacity() <= most,
            "{} pairs of room",
            series.capacity()
        );
    }

    /// A reader of the CSV that stops at its first row until the service has closed an idle connection (`closed`
    /// above 0): a reader slower than the service's limit of time without a request.
    struct SlowReader<'a> {
        csv: Vec<u8>,
        lines: usize,
        closed: &'a std::sync::atomic::AtomicUsize,
    }

    impl Write for SlowReader<'_> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            use std::sync::atomic::Ordering;
            use std::time::{Duration, Instant};
            self.csv.extend_from_slice(buf);
            let lines = self.lines + buf.iter().filter(|&&b| b == b'\n').count();
            // The header is the first line, the first row the second.
            if self.lines < 2 && lines >= 2 {
                let deadline = Instant::now() + Duration::from_secs(30);
                while self.closed.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            self.lines = lines;
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// A pipe service named `name` that answers as [`store_service`] over `stored` and closes a connection that sent
    /// no request for `idle`, as the collector does after 10 minutes (`Limits::idle_timeout`): it sends an error for
    /// no request, "idle for too long", closes the pipe, then counts it in `closed`. Returns the listener and the
    /// count of its connections.
    fn idle_closing(
        name: &str,
        stored: Vec<Stored>,
        idle: std::time::Duration,
        closed: &std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) -> (
        perfy_ipc::server::Listener,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) {
        use perfy_ipc::conn::Incoming;
        use perfy_ipc::server::{Connection, Handler, Listener, ListenerConfig};
        use perfy_wire::frame::MAX_RESPONSE_PAYLOAD;
        use perfy_wire::ui::{ClientMessage, ErrorReply, HelloAck, PROTO_VERSION, ServerMessage};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, Instant};
        let connections = Arc::new(AtomicUsize::new(0));
        let (count, closed, stored) = (
            Arc::clone(&connections),
            Arc::clone(closed),
            Arc::new(stored),
        );
        let handler: Handler = Arc::new(move |mut c: Connection| {
            count.fetch_add(1, Ordering::SeqCst);
            let asked = std::cell::RefCell::new(Vec::new());
            let mut service = store_service(&stored, &asked);
            let send = |c: &mut Connection, m: ServerMessage| {
                m.to_payload().is_ok_and(|p| {
                    c.conn
                        .write_payload(&p, MAX_RESPONSE_PAYLOAD, Duration::from_secs(5))
                        .is_ok()
                })
            };
            loop {
                let message = match c.conn.read_frame(Instant::now() + idle) {
                    Ok(Incoming::Frame(p)) => ClientMessage::from_payload(&p),
                    Ok(Incoming::TimedOut) => break,
                    _ => return,
                };
                let Ok(m) = message else { return };
                let reply = match m.request {
                    Request::Hello(_) => Ok(Reply::HelloAck(HelloAck {
                        proto_version: PROTO_VERSION,
                        build_id: perfy_ipc::client::build_id(),
                    })),
                    other => service(other),
                };
                let answer = match reply {
                    Ok(reply) => ServerMessage::Reply {
                        req_id: m.req_id,
                        reply,
                    },
                    Err(detail) => ServerMessage::Error(ErrorReply {
                        req_id: Some(m.req_id),
                        code: ErrorCode::BadRequest,
                        detail,
                    }),
                };
                if !send(&mut c, answer) {
                    return;
                }
            }
            send(
                &mut c,
                ServerMessage::Error(ErrorReply {
                    req_id: None,
                    code: ErrorCode::Timeout,
                    detail: "idle for too long".to_owned(),
                }),
            );
            // The pipe is closed before the reader is let go.
            drop(c);
            closed.fetch_add(1, Ordering::SeqCst);
        });
        let user = perfy_win::token::process_user_sid().expect("the user's SID");
        let sddl = perfy_ipc::sddl::console_host(&user).expect("a descriptor");
        let listener = Listener::start(ListenerConfig::new(name, sddl), handler).expect("listens");
        (listener, connections)
    }

    /// R506-2 (BC-3343): the service closes a connection that sent no request for 10 minutes, and an export sends none
    /// while it writes a window's rows, so a reader of its output slower than that made the next request fail and
    /// left a partial CSV. A reader that stops at its first row until the service closed the idle connection now gets
    /// every row: the request that found the connection closed went again over a new one.
    #[test]
    fn os_an_export_goes_on_after_the_service_closed_its_idle_connection() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let name = perfy_ipc::name::test_name();
        // One sample on each side of the 02:00 cut: two request windows.
        let cut = day() + 7_200;
        let stored = vec![Stored::new("cpu.busy", &[(cut - 1, 1.0), (cut, 2.0)])];
        let closed = Arc::new(AtomicUsize::new(0));
        // Long beside the export's other pauses, so that only the reader's wait lets a connection go idle.
        let (server, connections) =
            idle_closing(&name, stored, std::time::Duration::from_secs(1), &closed);
        let endpoint = Endpoint::console(&name).expect("a test pipe name");
        let mut reader = SlowReader {
            csv: Vec::new(),
            lines: 0,
            closed: &closed,
        };
        let result = Service::connect(&endpoint).and_then(|mut service| {
            export(
                &mut |r| service.ask(r),
                &window(cut - 1, cut + 1),
                None,
                &mut reader,
            )
        });
        server.stop();
        assert_eq!(
            (
                result.map(|s| s.rows),
                String::from_utf8_lossy(&reader.csv).into_owned(),
                connections.load(Ordering::SeqCst) > 1
            ),
            (
                Ok(2),
                "utc,metric,entity,source,unit,value,text\n\
                 2026-12-19T01:59:59Z,cpu.busy,sys,pdh,count,1,\n\
                 2026-12-19T02:00:00Z,cpu.busy,sys,pdh,count,2,\n"
                    .to_owned(),
                true
            )
        );
    }

    /// Item 506: the samples of one window are written by second, then in catalogue order, each once, whatever the
    /// series hold: one empty, one with a second the others lack.
    #[test]
    fn the_merge_writes_each_second_in_catalogue_order() {
        let columns = vec![
            vec![(0, 1.0), (2, 2.0)],
            Vec::new(),
            vec![(1, 3.0), (2, 4.0), (7_199, 5.0)],
        ];
        let mut rows = Vec::new();
        merge(&columns, |second, at, v| {
            rows.push((second, at, v));
            Ok(())
        })
        .expect("merged");
        assert_eq!(
            rows,
            [
                (0, 0, 1.0),
                (1, 2, 3.0),
                (2, 0, 2.0),
                (2, 2, 4.0),
                (7_199, 2, 5.0)
            ]
        );
    }

    /// Item 506: the largest reply to one request fits the 16 MiB frame of a reply: 64 series of the largest ids (an id
    /// takes up to 5 bytes), each of 7 200 columns and the wire's 1 024 gaps at the current time (a timestamp takes 8
    /// bytes; R506-3: gaps near 1970 took 1 to 5), encode to 9 400 900 bytes.
    #[test]
    fn the_largest_reply_fits_a_frame() {
        use perfy_wire::ui::{Gap, GapReason, MAX_GAPS, SeriesData, SeriesEnvelope, ServerMessage};
        let column = |index| Column {
            index,
            first: 1.0,
            min: 1.0,
            max: 1.0,
            last: 1.0,
        };
        let gap = |k: i64| Gap {
            from: Timestamp::from_secs(day() + k * 2),
            to: Timestamp::from_secs(day() + k * 2 + 1),
            reason: GapReason::Suspend,
        };
        let envelope = |id: u32| SeriesEnvelope {
            id: SeriesId(id),
            columns: (0..u16::try_from(CHUNK_SECONDS).expect("a width"))
                .map(column)
                .collect(),
            gaps: (0..MAX_GAPS as i64).map(gap).collect(),
        };
        let first = u32::MAX - (u32::try_from(CHUNK_IDS).expect("64 ids") - 1);
        let reply = ServerMessage::Reply {
            req_id: 1,
            reply: Reply::SeriesData(SeriesData {
                tier: Tier::Raw,
                series: (first..=u32::MAX).map(envelope).collect(),
            }),
        };
        let size = reply.to_payload().map(|p| p.len());
        assert!(size.as_ref().is_ok_and(|&n| n < 12 << 20), "{size:?}");
    }
}
