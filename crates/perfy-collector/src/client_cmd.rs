//! `perfy-collector client --pipe <name> ...`: a test and development client of a console host's UI pipe
//! (ipc.md §5). It authenticates the server (owner = the current user) before sending anything, sends
//! `Hello` as a CLI client, and prints one request's answer: `status`, `diagnostics`, `catalog`,
//! `query <metric>` (the series' envelope over the last minutes) or `subscribe <n>` (the first `n` live
//! frames, backlog of the live ring first).
//!
//! Free text from the server (status details, error details) is printed through `perfy_model::sanitize`.

use crate::cli::{ClientArgs, ClientRequest};
use crate::format;
use perfy_ipc::client::{Client, ServerCheck};
use perfy_model::sanitize::{self, MAX_DETAIL};
use perfy_model::time::Timestamp;
use perfy_wire::ui::{
    CatalogEntry, CatalogReply, ClientKind, Push, QuickCheck, Reply, Request, SeriesQuery,
    SeriesSelection, ServiceState, Tier,
};
use std::io::Write;
use std::time::Duration;

/// How long the client waits for the server.
const TIMEOUT: Duration = Duration::from_secs(10);
/// Columns of a `query` answer.
const QUERY_COLUMNS: u16 = 30;

/// A status as text; its detail is server text, so it is sanitized (the reason code is a fixed word).
fn status_word(s: &perfy_model::status::SourceStatus) -> String {
    sanitize::text(&s.to_string(), MAX_DETAIL + 64)
}

fn state_word(s: ServiceState) -> &'static str {
    match s {
        ServiceState::Starting => "starting",
        ServiceState::Running => "running",
        ServiceState::Stopping => "stopping",
    }
}

fn yes_no(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

fn tier_word(t: Tier) -> &'static str {
    match t {
        Tier::Raw => "raw",
        Tier::Minute => "1-min rollups",
        Tier::Hour => "1-h rollups",
    }
}

fn request(c: &mut Client, r: Request) -> Result<Reply, String> {
    c.request(r, TIMEOUT).map_err(|e| e.to_string())
}

fn catalogue(c: &mut Client) -> Result<(u64, Vec<CatalogEntry>), String> {
    match request(c, Request::Catalog { epoch: 0 })? {
        Reply::Catalog(CatalogReply::Full { epoch, series }) => Ok((epoch, series)),
        Reply::Catalog(CatalogReply::Unchanged { epoch }) => Ok((epoch, Vec::new())),
        other => Err(format!("unexpected answer {other:?}")),
    }
}

/// Runs one client command and writes its answer to `out`.
pub fn run(args: &ClientArgs, out: &mut dyn Write) -> Result<(), String> {
    let mut c = Client::connect(
        &args.pipe,
        &ServerCheck::console_host(),
        ClientKind::Cli,
        TIMEOUT,
    )
    .map_err(|e| format!("pipe {}: {e}", args.pipe))?;
    let w = |out: &mut dyn Write, line: String| {
        writeln!(out, "{line}").map_err(|e| format!("cannot write the output: {e}"))
    };
    match &args.request {
        ClientRequest::Status => {
            let Reply::Status(s) = request(&mut c, Request::Status)? else {
                return Err("unexpected answer to Status".to_owned());
            };
            w(
                out,
                format!(
                    "server PID {}, protocol {}, build {}",
                    c.server_pid(),
                    c.hello_ack().proto_version,
                    c.hello_ack().build_id.as_str()
                ),
            )?;
            w(
                out,
                format!(
                    "state {}; configuration error {}; no agent in session {}",
                    state_word(s.state),
                    yes_no(s.config_error),
                    yes_no(s.no_agent_in_session)
                ),
            )?;
            for src in &s.sources {
                w(
                    out,
                    format!(
                        "source {}: {}",
                        src.source.as_str(),
                        status_word(&src.status)
                    ),
                )?;
            }
        }
        ClientRequest::Diagnostics => {
            let Reply::Diagnostics(d) =
                request(&mut c, Request::Diagnostics { quick_check: false })?
            else {
                return Err("unexpected answer to Diagnostics".to_owned());
            };
            w(
                out,
                format!(
                    "protocol {}, build {}, up {}",
                    d.proto_version,
                    d.build_id.as_str(),
                    format::clock(d.uptime_us / 1_000_000)
                ),
            )?;
            w(
                out,
                format!(
                    "database {} B, WAL {} B, {} stored sample(s) in {} B; quick_check {}",
                    d.db_bytes,
                    d.wal_bytes,
                    d.stored_samples,
                    d.stored_sample_bytes,
                    match d.quick_check {
                        QuickCheck::NotRun => "not run".to_owned(),
                        QuickCheck::Ok => "ok".to_owned(),
                        QuickCheck::Failed { detail } =>
                            format!("failed: {}", sanitize::text(&detail, MAX_DETAIL)),
                    }
                ),
            )?;
            for p in &d.providers {
                w(
                    out,
                    format!(
                        "provider {}: {}, {} call(s) with values",
                        p.source.as_str(),
                        status_word(&p.status),
                        p.samples
                    ),
                )?;
            }
            // ADVICE-BG: the last Advice evaluation's part times (protocol 5).
            if let Reply::AdviceStatus(a) = request(&mut c, Request::AdviceStatus)? {
                for line in advice_lines(&a) {
                    w(out, line)?;
                }
            }
        }
        ClientRequest::Catalog => {
            let (epoch, series) = catalogue(&mut c)?;
            w(out, format!("{} series (epoch {epoch})", series.len()))?;
            for e in &series {
                w(
                    out,
                    format!(
                        "{:>5}  {}  {}  {}  {}",
                        e.id.0,
                        e.desc.key.metric.as_str(),
                        e.desc.key.entity.as_str(),
                        e.desc.key.source.as_str(),
                        e.desc.unit.symbol()
                    ),
                )?;
            }
        }
        ClientRequest::Query {
            metric,
            entity,
            minutes,
        } => {
            let (_, series) = catalogue(&mut c)?;
            let matching: Vec<&CatalogEntry> = series
                .iter()
                .filter(|e| e.desc.key.metric.as_str() == metric)
                .filter(|e| {
                    entity
                        .as_ref()
                        .is_none_or(|k| e.desc.key.entity.as_str() == k)
                })
                .collect();
            let e = match matching.as_slice() {
                [one] => *one,
                [] => return Err(format!("no series matches the metric {metric:?}")),
                several => {
                    return Err(format!(
                        "{} series match the metric {metric:?}; choose one with --entity: {}",
                        several.len(),
                        several
                            .iter()
                            .map(|e| e.desc.key.entity.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
            };
            let to = format::utc_now();
            let range = i64::try_from(*minutes)
                .unwrap_or(i64::MAX)
                .saturating_mul(60_000_000);
            let from = Timestamp::from_micros(to.micros().saturating_sub(range));
            let q = SeriesQuery {
                ids: vec![e.id],
                from,
                to,
                px: QUERY_COLUMNS,
            };
            let Reply::SeriesData(data) = request(&mut c, Request::QuerySeries(q))? else {
                return Err("unexpected answer to QuerySeries".to_owned());
            };
            let env = data.series.first().ok_or("no envelope in the answer")?;
            w(
                out,
                format!(
                    "{} {} ({}) from {} to {}: {}, {} column(s), {} gap(s)",
                    metric,
                    e.desc.key.entity.as_str(),
                    e.desc.key.source.as_str(),
                    format::utc(from),
                    format::utc(to),
                    tier_word(data.tier),
                    env.columns.len(),
                    env.gaps.len()
                ),
            )?;
            let col_us = range / i64::from(QUERY_COLUMNS);
            let lsb = e.desc.resolution.lsb();
            for col in &env.columns {
                let start = Timestamp::from_micros(
                    from.micros()
                        .saturating_add(col_us.saturating_mul(i64::from(col.index))),
                );
                let v = |x: f32| format::value(e.desc.unit, metric, lsb, f64::from(x));
                w(
                    out,
                    format!(
                        "{}  min {}  max {}  last {}",
                        format::utc(start),
                        v(col.min),
                        v(col.max),
                        v(col.last)
                    ),
                )?;
            }
        }
        ClientRequest::Subscribe { frames } => {
            let Reply::Subscribed { sub_id } =
                request(&mut c, Request::Subscribe(SeriesSelection::All))?
            else {
                return Err("unexpected answer to Subscribe".to_owned());
            };
            w(out, format!("subscription {sub_id}"))?;
            let mut seen = 0u64;
            while seen < *frames {
                match c.next_push(TIMEOUT).map_err(|e| e.to_string())? {
                    Some((_, Push::Frame(f))) => {
                        seen += 1;
                        w(
                            out,
                            format!(
                                "{} group {}: {} sample(s)",
                                format::utc(f.tick),
                                f.group.0,
                                f.samples.len()
                            ),
                        )?;
                    }
                    Some((_, Push::Lagged { dropped })) => {
                        w(out, format!("lagged: {dropped} frame(s) dropped"))?;
                    }
                    None => return Err(format!("no frame within {} s", TIMEOUT.as_secs())),
                }
            }
        }
    }
    Ok(())
}

/// The `diagnostics` lines of an `AdviceStatus` reply: the result's time, whether an evaluation runs, and the last
/// evaluation's outcome, total and parts (names escaped: server text).
pub fn advice_lines(a: &perfy_wire::advice::AdviceStatusReply) -> Vec<String> {
    use perfy_wire::advice::EvaluationOutcome;
    let mut out = vec![format!(
        "advice: result {}, {} evaluation(s) since the start{}",
        a.computed_at.map_or_else(
            || "not computed yet".to_owned(),
            |t| format!("of {}", format::utc(t))
        ),
        a.evaluations,
        if a.running { ", one running now" } else { "" }
    )];
    if let Some(l) = &a.last {
        let outcome = match l.outcome {
            EvaluationOutcome::Done => "done",
            EvaluationOutcome::Failed => "failed",
            EvaluationOutcome::DeadlinePassed => "past its deadline",
            EvaluationOutcome::Stopped => "stopped",
        };
        let parts: Vec<String> = l
            .parts
            .iter()
            .map(|p| {
                format!(
                    "{} {:.2} s",
                    sanitize::text(p.name.as_str(), MAX_DETAIL),
                    p.us as f64 / 1e6
                )
            })
            .collect();
        out.push(format!(
            "advice: last evaluation {outcome} in {:.2} s, started {}: {}",
            l.total_us as f64 / 1e6,
            format::utc(l.started),
            parts.join(", ")
        ));
        if let Some(e) = &l.error {
            out.push(format!(
                "advice: last evaluation error: {}",
                sanitize::text(e.as_str(), MAX_DETAIL)
            ));
        }
    }
    out
}
