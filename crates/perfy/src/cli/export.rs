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
//!   with a local-AI tag); for such a value the export asks the per-second Timeline of the chunk once, whose runs
//!   name each second's tags exactly, and writes those names and the exact bitset ([`tag_names`]). The text ends in
//!   `+?` only when that answer is missing or does not give the stored value (an older service).
//! - Entities never carry identifiers ([`entity_text`]: a disk by model, never its serial number; a GPU by
//!   vendor and device id; an interface by its position in the catalogue, `net/0`, never any part of its GUID,
//!   which is stable per machine). Redaction is also on by default, as for reports ([`super::redact`]): the entity
//!   texts pass through it; `--no-redact` skips that pass.
//! - Requests go in chunks of [`CHUNK_SECONDS`] and [`CHUNK_IDS`] series over one connection, and rows are
//!   written as they arrive, so memory stays bounded.

use super::redact::Redactor;
use super::report::parse_utc;
use super::{endpoint, usage};
use crate::ui::source::pipe::{Endpoint, REQUEST_TIMEOUT};
use perfy_analyze::advice::date::utc_text;
use perfy_analyze::label::{LabelReason, State, Tag, Tags};
use perfy_analyze::mapper::{disk_model, gpu_device};
use perfy_analyze::record::Role;
use perfy_analyze::workload::Workload;
use perfy_ipc::client::Client;
use perfy_model::identity::{EntityKey, SeriesId};
use perfy_model::sanitize;
use perfy_model::time::Timestamp;
use perfy_wire::ui::{CatalogEntry, CatalogReply, ClientKind, Reply, Request, SeriesQuery, Tier};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::Write;
use std::process::ExitCode;

/// The longest window: one day.
pub const MAX_SECONDS: i64 = 86_400;
/// Seconds per request (one column per second).
pub const CHUNK_SECONDS: i64 = 3_600;
/// Series per request: 16 series of 3 600 columns of 18 bytes make about 1 MB, well below the 16 MiB reply limit.
pub const CHUNK_IDS: usize = 16;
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
    if reply.runs_left_out > 0 || reply.notes.iter().any(|n| n.as_str().contains("merged")) {
        return None;
    }
    let mut out = BTreeMap::new();
    for run in reply.runs.iter().filter(|r| r.tags.len() < MAX_TAGS) {
        let names: Vec<String> = run.tags.iter().map(|t| t.as_str().to_owned()).collect();
        let first = run.from.micros().div_euclid(1_000_000);
        let end = run.to.micros().div_euclid(1_000_000);
        // A run lies within the asked range, at most a chunk of seconds.
        for second in first..end.min(first.saturating_add(CHUNK_SECONDS)) {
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
    entity: String,
    source: String,
    unit: String,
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
            Selected {
                id: e.id,
                metric: e.desc.key.metric.as_str().to_owned(),
                entity,
                source: sanitize::text(e.desc.key.source.as_str(), 64),
                unit: e.desc.unit.symbol().to_owned(),
            }
        })
        .collect()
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
    let total = args.to.micros_since(args.from) / 1_000_000;
    let mut offset = 0i64;
    while offset < total {
        let seconds = CHUNK_SECONDS.min(total - offset);
        let from = Timestamp::from_secs(args.from.micros() / 1_000_000 + offset);
        let to = Timestamp::from_secs(args.from.micros() / 1_000_000 + offset + seconds);
        // Rows of this chunk, by second, then in catalogue order.
        let mut rows: Vec<(u16, usize, f32)> = Vec::new();
        for (part, group) in selected.chunks(CHUNK_IDS).enumerate() {
            let query = SeriesQuery {
                ids: group.iter().map(|s| s.id).collect(),
                from,
                to,
                px: u16::try_from(seconds).map_err(|_| "chunk too long".to_owned())?,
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
                rows.extend(envelope.columns.iter().map(|c| (c.index, at, c.last)));
            }
        }
        rows.sort_by_key(|&(second, at, _)| (second, at));
        // LE-25: the chunk's tags by name, asked once and only for a tags value beyond the float's precision.
        let mut names: Option<Option<BTreeMap<i64, Vec<String>>>> = None;
        for (second, at, v) in rows {
            let Some(s) = selected.get(at) else {
                return Err("the reply names a series that was not asked for".to_owned());
            };
            let t = Timestamp::from_secs(from.micros() / 1_000_000 + i64::from(second));
            let mut value = value_text(v);
            let mut text = label_text(&s.metric, f64::from(v)).unwrap_or_default();
            if s.metric == "label.tags" && f64::from(v) >= TAGS_EXACT_BELOW {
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
                field(&s.metric),
                field(&s.entity),
                field(&s.source),
                field(&s.unit),
                value,
                field(&text)
            )
            .map_err(io)?;
            summary.rows += 1;
        }
        offset += seconds;
    }
    out.flush().map_err(io)?;
    Ok(summary)
}

fn connect(endpoint: &Endpoint) -> Result<Client, String> {
    Client::connect(
        &endpoint.name,
        &endpoint.check,
        ClientKind::Cli,
        REQUEST_TIMEOUT,
    )
    .map_err(|e| crate::ui::source::SourceError::from(e).to_string())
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
    let mut client = match connect(&endpoint) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("perfy export: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut ask = |r: Request| {
        client
            .request(r, REQUEST_TIMEOUT)
            .map_err(|e| crate::ui::source::SourceError::from(e).to_string())
    };
    let redactor = args.redact.then(Redactor::from_env);
    let result = match &args.out {
        None => {
            let stdout = std::io::stdout();
            let mut w = std::io::BufWriter::new(stdout.lock());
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
    let mut w = std::io::BufWriter::new(file);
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
}
