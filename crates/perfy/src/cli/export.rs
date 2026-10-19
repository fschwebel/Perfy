//! `perfy export --from <utc> --to <utc> [--metric <name>|<prefix>.*]... [--out <file>] [--no-redact]
//! [--pipe <name>]` (M10): the stored series of a window as CSV, one row per sample, for the M10 tools
//! (`cargo xtask compare-hwinfo`, `cargo xtask calibrate`) and spreadsheets.
//!
//! - Read over the UI pipe like the window (`QuerySeries` with one column per second), so it works for the
//!   reader of the installed service, whose database the user cannot open. Raw data only: the store keeps it
//!   30 days; an older window, or one longer than [`MAX_SECONDS`], is refused.
//! - Columns: `utc,metric,entity,source,unit,value,text`. `utc` is the second of the sample
//!   (`YYYY-MM-DDTHH:MM:SSZ`); `value` uses `.` as the decimal separator and no grouping, whatever the locale
//!   (ui.md: CSV export is invariant); `text` names the code of a `label.*` series (state, role, workload,
//!   reason, tags joined with `+`) and is empty otherwise. Values travel as `f32` on the wire, so a tag bitset
//!   with a bit at 2^24 or above and bits more than 24 places below it loses the low bits: such a text ends in
//!   `+?`.
//! - Entities never carry identifiers ([`entity_text`]: a disk by model, never its serial number; a GPU by
//!   vendor and device id; an interface by the first group of its GUID). Redaction is also on by default, as
//!   for reports ([`super::redact`]): the entity texts pass through it; `--no-redact` skips that pass.
//! - Requests go in chunks of [`CHUNK_SECONDS`] and [`CHUNK_IDS`] series over one connection, and rows are
//!   written as they arrive, so memory stays bounded.

use super::redact::Redactor;
use super::report::parse_utc;
use super::{endpoint, usage};
use crate::ui::source::pipe::{Endpoint, REQUEST_TIMEOUT};
use perfy_analyze::advice::date::utc_text;
use perfy_analyze::label::{LabelReason, State, Tags};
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
/// (`gpu/1002:7550`), a disk by model (`disk/<model>`, never its serial number), an interface by the first group
/// of its GUID (`net/{1a2b3c4d...}`); other entities as stored (`cpu/pkg0/ccd1/core3/lp7`, `mem`, `sys`, ...).
pub fn entity_text(e: &EntityKey) -> String {
    match e.kind() {
        "gpu" => format!(
            "gpu/{}",
            gpu_device(e).unwrap_or_else(|| "unknown".to_owned())
        ),
        "disk" => format!(
            "disk/{}",
            disk_model(e).map_or_else(|| "unknown".to_owned(), |m| sanitize::text(&m, 40))
        ),
        "net" => {
            let id = e.as_str().trim_start_matches("net/{");
            format!("net/{{{}...}}", id.get(..8).unwrap_or(id))
        }
        _ => e.as_str().to_owned(),
    }
}

fn select(
    series: &[CatalogEntry],
    args: &ExportArgs,
    redactor: Option<&Redactor>,
) -> Vec<Selected> {
    // Two entities that read the same once shortened (two disks of one model) stay apart: `#2`, `#3`, ...
    let mut labels: BTreeMap<String, String> = BTreeMap::new();
    let mut taken: BTreeMap<String, u32> = BTreeMap::new();
    series
        .iter()
        .filter(|e| selects(&args.metrics, e.desc.key.metric.as_str()))
        .map(|e| {
            let raw = e.desc.key.entity.as_str().to_owned();
            let entity = labels
                .entry(raw)
                .or_insert_with(|| {
                    let text = entity_text(&e.desc.key.entity);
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
                    "this window has no raw data any more (the store keeps it 30 days); export a newer window"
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
        for (second, at, v) in rows {
            let Some(s) = selected.get(at) else {
                return Err("the reply names a series that was not asked for".to_owned());
            };
            let t = Timestamp::from_secs(from.micros() / 1_000_000 + i64::from(second));
            let text = label_text(&s.metric, f64::from(v)).unwrap_or_default();
            writeln!(
                out,
                "{},{},{},{},{},{},{}",
                utc_text(t),
                field(&s.metric),
                field(&s.entity),
                field(&s.source),
                field(&s.unit),
                value_text(v),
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
            Ok(file) => {
                let mut w = std::io::BufWriter::new(file);
                let r = export(&mut ask, &args, redactor.as_ref(), &mut w);
                r.and_then(|s| {
                    w.into_inner()
                        .map_err(|e| e.to_string())
                        .and_then(|f| f.sync_all().map_err(|e| e.to_string()))
                        .map(|()| s)
                })
            }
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

#[cfg(test)]
mod tests {
    use super::*;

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
        let disk = EntityKey::disk("WDC WD60EZAZ-00SF3B0", "ZR1ABCDE").expect("disk");
        assert_eq!(entity_text(&disk), "disk/WDC WD60EZAZ-00SF3B0");
        let gpu = EntityKey::gpu(r"PCI\VEN_1002&DEV_7550&SUBSYS_12345678&REV_C0\4&1A2B3C4D&0&0019")
            .expect("gpu");
        assert_eq!(entity_text(&gpu), "gpu/1002:7550");
        let net = EntityKey::net("{1a2b3c4d-0000-1111-2222-333344445555}").expect("net");
        assert_eq!(entity_text(&net), "net/{1a2b3c4d...}");
        assert_eq!(
            entity_text(&EntityKey::cpu_logical(0, 1, 3, 7)),
            "cpu/pkg0/ccd1/core3/lp7"
        );
        assert_eq!(entity_text(&EntityKey::memory()), "mem");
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
}
