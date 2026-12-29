//! `perfy report` (advisor.md §7, §8; report-style.md): a Markdown report written by the client in its own
//! security context from the collector's `Advice` and `Status` answers. The collector never opens a path the
//! client chose.
//!
//! Layout: title, a summary, the as-of line, a header (generation time UTC, Perfy and classifier versions, data
//! window, coverage, redaction state), then the Advice page's groups (DEC-210, `pages::advice::groups`): "To act
//! on" ranked, "For information" and "Early signals" in full, "All good" and "Not enough data" as short lists, the
//! checks that do not apply to the PC left out, then "Declined" (DEC-208: the items declined in the window, read from
//! its per-user settings, `ui.toml`, when present); then each workload's evidence (sessions, time, limiter shares), the
//! change events, annotations and runs of the window, and an appendix with the inputs read and the sensor coverage.
//! An item's cause and episodes (DEC-206) are evidence lines, as the collector sends them.
//!
//! Every string from the collector is redacted (unless `--no-redact`) and then escaped as Markdown text
//! (`perfy_model::sanitize::markdown`), so no link, image, HTML or emphasis comes from data. Numbers keep the
//! collector's invariant `.` decimal point.
//!
//! Usage: `perfy report [--out <file>] [--no-redact] [--at <utc>] [--pipe <name>]` (debug builds also take
//! `--generated <utc>` so that tests get a fixed header). `--out` writes a new file (an existing file, a link or a
//! network path is refused, `perfy_win::outfile`); without it the report goes to standard output.
//! `perfy report --hardware [--out <file>] [--no-redact]` writes the hardware report instead ([`super::hwreport`]):
//! no `Advice` request, and `--at` is refused with it.

use super::redact::{self, Redactor};
use super::{endpoint, request, usage};
use crate::ui::pages::advice::decline::{self, Declines};
use crate::ui::pages::advice::groups::{self, Entry, Group};
use perfy_analyze::advice::date::{Date, utc_text};
use perfy_analyze::shares::{Digits, listed};
use perfy_model::sanitize;
use perfy_model::time::Timestamp;
use perfy_wire::advice::{AdviceReply, EventKind, ItemState, Line, WorkloadBlock};
use perfy_wire::ui::{InventorySnapshot, Reply, Request, StatusReply};
use std::process::ExitCode;

/// Longest escaped string, bytes.
const MAX_TEXT: usize = 2048;

/// The appendix's sources line for a status sent before the service published its sources' statuses
/// (`source_names::status_pending`, item 647 review, BC-3900): it lists no source, which says nothing about them, so
/// the line says so and how to get them, as `hwreport::STATUS_PENDING` does for the hardware report.
pub const SOURCES_PENDING: &str = "- Sources: not known yet: the service had not sent their status when this \
     report was made, as happens while it starts. Run perfy report again in a few seconds: it will then list them.";

/// What the report is built from.
pub struct ReportInput<'a> {
    pub advice: &'a AdviceReply,
    pub status: Option<&'a StatusReply>,
    /// The inventory, to name the devices of the limiter shares as the window does (LV-08); `None`: not read.
    pub inventory: Option<&'a InventorySnapshot>,
    pub generated: Timestamp,
    pub version: &'a str,
    /// `None`: `--no-redact`.
    pub redactor: Option<&'a Redactor>,
    /// The items declined in the window (DEC-208): listed under "Declined", not under "To act on".
    pub declines: &'a Declines,
    /// The session this command runs in, as the agent is concerned (item 576): the collector counts only the agent of
    /// the active console session, so a command in another session words a missing agent as the window does
    /// ([`crate::ui::agent_session`]). Read once per command by [`crate::ui::local::agent_session_now`] (`ConsoleHost`
    /// on a console host's pipe, [`crate::ui::app::for_endpoint`], item 647 review) and injected,
    /// so that a test never reads this PC's sessions.
    pub agent_session: crate::ui::agent_session::AgentSession,
}

struct Writer<'a> {
    /// The reply, to name the items an item comes after (LC-08).
    advice: &'a AdviceReply,
    /// The devices of the inventory, to name a share's device (LV-08).
    devices: crate::ui::device_names::DeviceNames,
    out: String,
    redactor: Option<&'a Redactor>,
}

impl Writer<'_> {
    /// Redacted, then escaped Markdown text.
    fn md(&self, raw: &str) -> String {
        match self.redactor {
            Some(r) => sanitize::markdown(&r.apply(raw), MAX_TEXT),
            None => sanitize::markdown(raw, MAX_TEXT),
        }
    }

    /// A change event, redacted as such (interface aliases, CR-R10-F01), then escaped Markdown text.
    fn md_change(&self, raw: &str) -> String {
        match self.redactor {
            Some(r) => sanitize::markdown(&r.change_event(raw), MAX_TEXT),
            None => sanitize::markdown(raw, MAX_TEXT),
        }
    }

    fn line(&mut self, text: &str) {
        self.out.push_str(text);
        self.out.push('\n');
    }

    fn list(&mut self, title: &str, items: &[Line], numbered: bool) {
        if items.is_empty() {
            return;
        }
        self.line(&format!("- {title}:"));
        for (n, i) in items.iter().enumerate() {
            let text = self.md(i.as_str());
            if numbered {
                self.line(&format!("  {}. {text}", n + 1));
            } else {
                self.line(&format!("  - {text}"));
            }
        }
    }

    /// One item under its group: its id, title and section, then its state, finding, steps, purchase, ceiling,
    /// evidence (the cause and the episodes first, as the collector sends them, DEC-206), missing inputs, sources
    /// and notes.
    fn item(&mut self, e: &Entry<'_>) {
        let i = e.item;
        let (id, title) = (self.md(i.id.as_str()), self.md(i.title.as_str()));
        self.line(&format!("### {id} {title} ({})", e.section.name()));
        self.line("");
        let state = self.md(&crate::ui::pages::advice::state_line(i));
        self.line(&format!("- State: {state}"));
        let summary = self.md(i.summary.as_str());
        if !summary.is_empty() {
            self.line(&format!("- Finding: {summary}"));
        }
        if !i.after.is_empty() {
            let after: Vec<String> = i
                .after
                .iter()
                .map(|a| self.md(&crate::ui::pages::advice::title_of(self.advice, a.as_str())))
                .collect();
            // T5-15 (item 387): the page's label; "After" did not say which comes first.
            self.line(&format!("- Do first: {}", after.join(", ")));
        }
        self.list("Free fixes", &i.actions, true);
        if let Some(p) = &i.purchase {
            let p = self.md(p.as_str());
            self.line(&format!("- Purchase: {p}"));
        }
        if let Some(c) = &i.ceiling {
            let c = self.md(c.as_str());
            // T5-14 (item 387): the page's label; REL-F04 (BC-3149): neutral, as the text says its kind.
            self.line(&format!("- Possible gain: {c}"));
        }
        if !i.evidence.is_empty() {
            self.line("- Evidence:");
            for e in &i.evidence {
                let (s, v) = (self.md(e.source.as_str()), self.md(e.value.as_str()));
                self.line(&format!("  - {s}: {v}"));
            }
        }
        self.list("Missing inputs", &i.missing, false);
        self.list("Sources", &i.sources, false);
        self.list("Notes", &i.notes, false);
        self.line("");
    }

    /// A workload's evidence under "Workloads": sessions and time, the evidence minimum, the state and limiter
    /// shares and the frame rate (its items are in the groups above).
    fn workload(&mut self, w: &WorkloadBlock) {
        let name = crate::ui::pages::advice::workload_name(w.workload);
        self.line(&format!("### {name}"));
        self.line("");
        let days = format!("{} {}", w.days, if w.days == 1 { "day" } else { "days" });
        let time = report_time(w.seconds);
        // T5-18 (item 387): the sessions in the workload's unit, "4 builds" for Compiling, as the page names them.
        let workload = perfy_analyze::workload::Workload::from_code(w.workload);
        let sessions = workload.map_or_else(
            || {
                format!(
                    "{} {}",
                    w.sessions,
                    if w.sessions == 1 {
                        "session"
                    } else {
                        "sessions"
                    }
                )
            },
            |k| {
                perfy_analyze::advice::words::sessions(
                    k,
                    usize::try_from(w.sessions).unwrap_or(usize::MAX),
                )
            },
        );
        // Other forms no sessions: no "0 sessions" beside its time (LUI-11).
        let evidence = if workload == Some(perfy_analyze::workload::Workload::Other) {
            format!("{time} on {days}")
        } else {
            format!("{sessions}, {time} on {days}")
        };
        self.line(&format!("- Evidence: {evidence}"));
        match &w.minimum {
            Some(m) if w.minimum_met => {
                let m = self.md(m.as_str());
                self.line(&format!("- Evidence minimum {m}: met"));
            }
            Some(m) => {
                let m = self.md(m.as_str());
                self.line(&format!(
                    "- Early signals (Low, {sessions}): evidence minimum {m} not met; no purchase is advised yet"
                ));
            }
            None => self.line(
                "- No workload-specific rules in v1; the time counts in the cross-workload rules",
            ),
        }
        // LV-08: states and devices named as the window names them ("Limited", "GPU AMD Radeon RX 9070", not
        // "LIMITED" and "GPU 1002:7550"), through `glossary::share_name_with`.
        // Item 623 (A-08): the page's rounding rule (`perfy_analyze::shares`), a share of zero left out as there.
        let shares = |v: &[perfy_wire::advice::Share], me: &Self| -> String {
            let parts: Vec<f64> = v.iter().map(|s| f64::from(s.share)).collect();
            v.iter()
                .zip(listed(&parts, 1.0, Digits::Tenth))
                .filter(|(_, share)| !share.is_zero())
                .map(|(s, share)| {
                    let (name, _) =
                        crate::ui::glossary::share_name_with(s.name.as_str(), &me.devices);
                    format!("{} {share}", me.md(&name))
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        // T5-26 (item 387): the page's labels, which say what the shares are of and define the frame rates.
        let states = shares(&w.states, self);
        if !states.is_empty() {
            self.line(&format!("- Time by state: {states}"));
        }
        let limiters = shares(&w.limiters, self);
        if !limiters.is_empty() {
            self.line(&format!("- Time by limiting part: {limiters}"));
        }
        if let (Some(a), Some(b)) = (w.fps_p50, w.fps_p1) {
            self.line(&format!(
                "- Frame rate: typical session median {a:.1} fps; lowest 1 % low of a session {b:.1} fps"
            ));
        }
        self.line("");
    }

    /// A group of items in full, "## <title>", ranked; nothing for an empty group.
    fn group(&mut self, title: &str, list: &[Entry<'_>]) {
        if list.is_empty() {
            return;
        }
        self.line(&format!("## {title}"));
        self.line("");
        for e in list {
            self.item(e);
        }
    }

    /// A group of items as a short list, "## <title>": "- <id> <title> (<section>): <finding>", and for an item
    /// waiting for data what decides it; nothing for an empty group.
    fn short_group(&mut self, title: &str, list: &[Entry<'_>]) {
        if list.is_empty() {
            return;
        }
        self.line(&format!("## {title}"));
        self.line("");
        for e in list {
            let i = e.item;
            let (id, name) = (self.md(i.id.as_str()), self.md(i.title.as_str()));
            let finding = self.md(&groups::finding(i));
            let mut line = format!("- {id} {name} ({}): {finding}", e.section.name());
            // T5-06 (item 387): as on the page, a waiting item lists what it lacks under its label, not as a sentence
            // built from the technical list; a passed check may carry a missing input it did without.
            if i.state == ItemState::InsufficientEvidence && !i.missing.is_empty() {
                let missing: Vec<String> = i.missing.iter().map(|m| self.md(m.as_str())).collect();
                line.push_str(&format!(" Missing inputs: {}.", missing.join("; ")));
            }
            self.line(&line);
        }
        self.line("");
    }

    /// "## Declined" (DEC-208): "- <id> <title> (<section>): declined on <date>"; nothing when none is declined.
    fn declined(&mut self, list: &[Entry<'_>], declines: &Declines) {
        if list.is_empty() {
            return;
        }
        self.line("## Declined");
        self.line("");
        for e in list {
            let i = e.item;
            let (id, name) = (self.md(i.id.as_str()), self.md(i.title.as_str()));
            let date = decline::holding(declines, i).map_or_else(String::new, |d| self.md(&d.date));
            self.line(&format!(
                "- {id} {name} ({}): declined on {date}",
                e.section.name()
            ));
        }
        self.line("");
    }
}

/// A workload's time in the report: hours with one decimal from 0.1 h, else minutes or seconds, so that a short
/// time is never written "0.0 h" (LUI-11, BC-321).
fn report_time(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds} s"),
        60..180 => format!("{} min", (seconds + 30) / 60),
        _ => format!("{:.1} h", seconds as f64 / 3600.0),
    }
}

/// The report as Markdown.
pub fn render(input: &ReportInput<'_>) -> String {
    let a = input.advice;
    let mut w = Writer {
        advice: a,
        // CR-R10-F01: an adapter's alias is the user's free text, which the window shows and the report does not
        // (item 302: a network limiter reads "Network").
        devices: crate::ui::device_names::DeviceNames::from_snapshot(input.inventory)
            .without_aliases(),
        out: String::new(),
        redactor: input.redactor,
    };
    w.line("# Perfy report");
    w.line("");
    // The page's groups and order (DEC-210, DEC-203, DEC-207): the one predicate of the window's count and badge.
    let to_act = crate::ui::pages::advice::acting(a, input.declines);
    let entries = groups::entries(a);
    let of = |g: Group| -> Vec<Entry<'_>> {
        groups::ranked(
            entries
                .iter()
                .filter(|e| crate::ui::pages::advice::group_of(e.item, input.declines) == g)
                .copied()
                .collect(),
        )
    };
    let act: Vec<String> = to_act
        .iter()
        .map(|e| e.item.id.as_str().to_owned())
        .collect();
    let alerts = to_act
        .iter()
        .filter(|e| e.item.state == ItemState::Alert)
        .count();
    let workloads: Vec<String> = a
        .workloads
        .iter()
        .filter(|b| crate::ui::pages::advice::has_data(b))
        .map(|b| {
            let name = crate::ui::pages::advice::workload_name(b.workload);
            match (&b.minimum, b.minimum_met) {
                (Some(_), true) => format!("{name} (evidence minimum met)"),
                (Some(_), false) => format!("{name} (early signals)"),
                (None, _) => format!("{name} (no workload rules)"),
            }
        })
        .collect();
    let first = to_act
        .first()
        .map(|e| e.item)
        .map(|i| {
            format!(
                " First: {} {}.",
                w.md(i.id.as_str()),
                w.md(i.title.as_str())
            )
        })
        .unwrap_or_default();
    let ids: Vec<String> = act.iter().map(|i| w.md(i)).collect();
    w.line(&format!(
        "Summary: {} {} to act on ({alerts} {}){}{} Workloads with data: {}.",
        act.len(),
        if act.len() == 1 { "item" } else { "items" },
        if alerts == 1 { "alert" } else { "alerts" },
        if ids.is_empty() {
            ".".to_owned()
        } else {
            format!(": {}.", ids.join(", "))
        },
        first,
        if workloads.is_empty() {
            "none".to_owned()
        } else {
            workloads.join(", ")
        }
    ));
    w.line("");
    w.line(&format!(
        "As of: {} (data window {} to {} UTC)",
        Date::of(a.at),
        utc_text(a.from),
        utc_text(a.to)
    ));
    w.line("");
    let versions: Vec<String> = a.versions.iter().map(u32::to_string).collect();
    w.line(&format!("- Generated: {}", utc_text(input.generated)));
    w.line(&format!(
        "- Perfy version: {}; classifier version: {}",
        w.md(input.version),
        if versions.is_empty() {
            "none".to_owned()
        } else {
            versions.join(", ")
        }
    ));
    w.line(&format!(
        "- Inventory: {}",
        a.inventory_at.map_or_else(
            || "no snapshot".to_owned(),
            |t| format!("taken {}", utc_text(t))
        )
    ));
    if let Some(l) = a
        .inputs
        .iter()
        .find(|l| l.as_str().starts_with("labels over the last"))
    {
        let l = w.md(l.as_str());
        w.line(&format!("- Coverage: {l}"));
    }
    match input.redactor {
        Some(_) => w.line(&format!(
            "- Redaction: on ({}); program names are kept, so read the report before you share it",
            redact::CLASSES
        )),
        None => w.line("- Redaction: off (--no-redact): the report may contain identifiers"),
    }
    w.line(
        "- Order: alerts, then advice, the cheapest first, then by score; then information, early signals, passed \
         checks, checks waiting for data and declined items; checks that do not apply to this PC are left out",
    );
    w.line("");
    w.line("## To act on");
    w.line("");
    if to_act.is_empty() {
        w.line("Nothing to act on.");
        w.line("");
    }
    for e in &to_act {
        w.item(e);
    }
    w.group("For information", &of(Group::Information));
    w.group("Early signals", &of(Group::EarlySignals));
    w.short_group("All good", &of(Group::AllGood));
    w.short_group("Not enough data", &of(Group::NotEnoughData));
    w.declined(&of(Group::Declined), input.declines);
    // DEC-143: a workload seen for seconds and without an item has no section, as on the Advice page.
    let seen: Vec<&WorkloadBlock> = a
        .workloads
        .iter()
        .filter(|b| crate::ui::pages::advice::has_data(b))
        .collect();
    if !seen.is_empty() {
        w.line("## Workloads");
        w.line("");
        for b in seen {
            w.workload(b);
        }
    }
    w.line("## Changes, annotations and runs");
    w.line("");
    if a.events.is_empty() {
        w.line("None in the data window.");
    } else {
        w.line("| Time (UTC) | Kind | Event |");
        w.line("|---|---|---|");
        for e in &a.events {
            // T5-28 (item 387): annotations and runs as the Advice page words them (`glossary::event_line`): "note"
            // or "change note", and a run's "took" and "CPU time" for the service's "wall" and "CPU".
            if matches!(e.kind, EventKind::Annotation | EventKind::Run) {
                let (label, text) = crate::ui::glossary::event_line(e.kind, e.text.as_str());
                let text = w.md(&text);
                w.line(&format!(
                    "| {} | {} | {text} |",
                    utc_text(e.at),
                    label.to_lowercase()
                ));
                continue;
            }
            let kind = match e.kind {
                EventKind::Change => "change",
                EventKind::Annotation => "annotation",
                EventKind::Run => "run",
                // The Sessions reply's kinds; an Advice reply never carries them.
                EventKind::Mark => "mark",
                EventKind::Sleep => "sleep",
                EventKind::Wake => "wake",
                EventKind::ClockStep => "clock step",
                EventKind::DiskFull => "disk full",
                EventKind::SetAside => "data set aside",
                EventKind::RecordingChange => "recording",
                EventKind::RetentionChange => "history size",
            };
            let text = match e.kind {
                EventKind::Change => w.md_change(e.text.as_str()),
                _ => w.md(e.text.as_str()),
            };
            w.line(&format!("| {} | {kind} | {text} |", utc_text(e.at)));
        }
    }
    w.line("");
    w.line("## Appendix: inputs and sensor coverage");
    w.line("");
    w.list("Inputs read by the collector", &a.inputs, false);
    if let Some(s) = input.status {
        if crate::ui::source_names::status_pending(s.state, s.sources.len(), input.agent_session) {
            w.line(SOURCES_PENDING);
        } else if s.sources.is_empty() {
            w.line("- Sources: none reported");
        } else {
            w.line("- Sources:");
        }
        // LV-08 (BC-405): one line per source, the worse status of the providers that share a name ("pdh" twice).
        // Item 338: each of the agent's GPU sources by its own state and its own part of the agent's merged GPU
        // status, as the window shows it (`source_names::own_words`).
        for e in &crate::ui::pages::sensors::merged_sources(&s.sources) {
            let id = e.source.as_str();
            // DEC-248: a GPU library of a vendor that this computer has no GPU of is not used, not "ok".
            let unused = crate::ui::support::unused_gpu_library(
                id,
                &crate::ui::pages::sensors::shown_status(id, &e.status),
                input.inventory,
            );
            let st = match (
                unused,
                crate::ui::source_names::own_words(input.agent_session, id, &e.status),
            ) {
                (Some(why), _) => format!("not used: {why}"),
                (None, Some(own)) => own.text(&|text, _| w.md(text)),
                // Item 619 review (BC-3787): a console host's broker sources and a failed query of the service
                // manager, whose reasons other states share.
                (None, None) => match crate::ui::source_names::broker_link(id, &e.status) {
                    Some(link) => w.md(&link.report_text(&crate::ui::off::detail(&e.status))),
                    None => w.md(&input.agent_session.status_text(&e.status)),
                },
            };
            let n = w.md(id);
            w.line(&format!("  - {n}: {st}"));
        }
        if s.no_agent_in_session {
            w.line(&format!("- {}", input.agent_session.no_agent_banner()));
        }
    } else {
        w.line("- Sources: not read");
    }
    w.out
}

/// The command line of `perfy report`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReportArgs {
    pub out: Option<String>,
    pub redact: bool,
    pub at: Option<Timestamp>,
    pub generated: Option<Timestamp>,
    pub pipe: Option<String>,
    /// `--hardware`: the hardware report ([`super::hwreport`]).
    pub hardware: bool,
}

/// `YYYY-MM-DDTHH:MM:SSZ`.
pub fn parse_utc(v: &str) -> Option<Timestamp> {
    let (date, time) = v.strip_suffix('Z')?.split_once('T')?;
    let day = Date::parse(date)?;
    let mut hms = time.split(':').map(|p| {
        (p.len() == 2 && p.bytes().all(|b| b.is_ascii_digit()))
            .then(|| p.parse::<i64>().ok())
            .flatten()
    });
    let (h, m, s) = (hms.next()??, hms.next()??, hms.next()??);
    if hms.next().is_some() || h > 23 || m > 59 || s > 59 {
        return None;
    }
    day.start()
        .checked_add_micros(((h * 60 + m) * 60 + s) * 1_000_000)
}

fn utc(option: &str, v: &str) -> Result<Timestamp, String> {
    parse_utc(v).ok_or_else(|| format!("{option} must be a UTC time like 2026-10-04T12:00:00Z"))
}

pub fn parse(args: &[String]) -> Result<ReportArgs, String> {
    let mut a = ReportArgs {
        redact: true,
        ..ReportArgs::default()
    };
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = |what: &str| it.next().cloned().ok_or(format!("{what} needs a value"));
        match arg.as_str() {
            "--out" if a.out.is_none() => a.out = Some(value("--out")?),
            "--no-redact" if a.redact => a.redact = false,
            "--at" if a.at.is_none() => a.at = Some(utc("--at", &value("--at")?)?),
            "--generated" if a.generated.is_none() && cfg!(debug_assertions) => {
                a.generated = Some(utc("--generated", &value("--generated")?)?);
            }
            "--pipe" if a.pipe.is_none() => a.pipe = Some(value("--pipe")?),
            "--hardware" if !a.hardware => a.hardware = true,
            other => return Err(format!("unexpected argument {other:?}")),
        }
    }
    if a.hardware && a.at.is_some() {
        return Err(
            "--at applies to the advice report; --hardware reports the current state".to_owned(),
        );
    }
    Ok(a)
}

/// How long `perfy report` waits for the service's Advice result (ADVICE-BG; each evaluation's deadline is 60 s).
/// ADVICE-PARTS: with `--at` the service's worker evaluates that time after the evaluation it may be running, so
/// the wait covers two deadlines and the pauses.
pub const PREPARING_WAIT: std::time::Duration = std::time::Duration::from_secs(150);
/// The pause between two `Advice` requests while the result is being prepared.
const PREPARING_PAUSE: std::time::Duration = std::time::Duration::from_secs(2);

/// The `Advice` request, asked again while the service prepares the result (at most [`PREPARING_WAIT`]).
fn advice(endpoint: &crate::cli::Endpoint, at: Option<Timestamp>) -> Result<Reply, String> {
    let start = std::time::Instant::now();
    let mut said = false;
    loop {
        match crate::cli::request_client(endpoint, Request::Advice { at }) {
            Err(perfy_ipc::client::ClientError::Server(r))
                if r.is_preparing() && start.elapsed() < PREPARING_WAIT =>
            {
                if !said {
                    eprintln!("perfy report: the advice is being prepared; waiting for it");
                    said = true;
                }
                std::thread::sleep(PREPARING_PAUSE);
            }
            other => {
                return other.map_err(|e| crate::ui::source::SourceError::from(e).to_string());
            }
        }
    }
}

pub fn main(args: &[String]) -> ExitCode {
    let args = match parse(args) {
        Ok(a) => a,
        Err(e) => return usage("report", &e),
    };
    let endpoint = match endpoint(args.pipe.as_deref()) {
        Ok(e) => e,
        Err(e) => return usage("report", &e),
    };
    if args.hardware {
        return super::hwreport::main(&args, &endpoint);
    }
    let advice = match advice(&endpoint, args.at) {
        Ok(Reply::Advice(a)) => *a,
        Ok(_) => {
            eprintln!("perfy report: unexpected reply");
            return ExitCode::FAILURE;
        }
        Err(e) => {
            eprintln!("perfy report: {e}");
            return ExitCode::FAILURE;
        }
    };
    let status = match request(&endpoint, Request::Status) {
        Ok(Reply::Status(s)) => Some(s),
        _ => None,
    };
    let inventory = match request(&endpoint, Request::Inventory) {
        Ok(Reply::Inventory(s)) => s,
        _ => None,
    };
    let redactor = args.redact.then(Redactor::from_env);
    // DEC-208: the items declined in the window, from its settings when they exist and read (none otherwise).
    let declines = crate::ui::prefs::PrefsStore::user_default()
        .map(|store| store.load().1.advice_declined)
        .unwrap_or_default();
    let text = render(&ReportInput {
        advice: &advice,
        status: status.as_ref(),
        inventory: inventory.as_ref(),
        generated: args.generated.unwrap_or_else(now),
        version: &perfy_model::build::version_text(),
        redactor: redactor.as_ref(),
        declines: &declines,
        agent_session: crate::ui::app::for_endpoint(
            crate::ui::local::agent_session_now(),
            Some(&endpoint),
        ),
    });
    emit(&text, args.out.as_deref(), args.redact)
}

/// The current UTC time, for a report's header.
pub(crate) fn now() -> Timestamp {
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    Timestamp::from_micros(i64::try_from(since.as_micros()).unwrap_or(i64::MAX))
}

/// Writes a report to standard output, or to the new file `out` (`perfy_win::outfile::write_new`: an existing
/// file, a link or a network path is refused); shared by the advice and the hardware report.
pub(crate) fn emit(text: &str, out: Option<&str>, redact: bool) -> ExitCode {
    match out {
        None => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Some(path) => match perfy_win::outfile::write_new(path, text.as_bytes()) {
            Ok(()) => {
                eprintln!(
                    "perfy report: written to {} ({} bytes, redaction {})",
                    sanitize::text(path, 260),
                    text.len(),
                    if redact { "on" } else { "off" }
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!(
                    "perfy report: cannot write {}: {e}",
                    sanitize::text(path, 260)
                );
                ExitCode::FAILURE
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// BC-321: a short workload time is not rounded to "0.0 h".
    #[test]
    fn short_workload_times_are_not_rounded_to_zero_hours() {
        assert_eq!(report_time(47), "47 s");
        assert_eq!(report_time(150), "3 min");
        assert_eq!(report_time(180), "0.1 h");
        assert_eq!(report_time(57_600), "16.0 h");
    }

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn options_parse_and_redaction_is_on_by_default() {
        let a = parse(&args("--out r.md --at 2026-10-04T12:00:00Z")).expect("valid");
        assert!(a.redact);
        assert_eq!(a.out.as_deref(), Some("r.md"));
        assert_eq!(a.at, Some(Timestamp::from_secs(1_791_115_200)));
        assert!(!parse(&args("--no-redact")).expect("valid").redact);
        for bad in [
            "--at soon",
            "--out",
            "--no-redact --no-redact",
            "x",
            "--at 2026-10-04T24:00:00Z",
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad}");
        }
    }

    /// HR-1 (T1): `--hardware` is taken once, works with the output options and refuses `--at`.
    #[test]
    fn the_hardware_report_is_parsed_once_and_refuses_a_time() {
        let a = parse(&args("--hardware --out h.md --no-redact")).expect("valid");
        assert!(a.hardware && !a.redact);
        assert_eq!(a.out.as_deref(), Some("h.md"));
        assert!(!parse(&args("--out r.md")).expect("valid").hardware);
        for bad in [
            "--hardware --hardware",
            "--hardware --at 2026-10-04T12:00:00Z",
            "--at 2026-10-04T12:00:00Z --hardware",
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad}");
        }
    }
}
