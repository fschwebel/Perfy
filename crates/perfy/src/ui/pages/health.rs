//! The Perfy health card of About (ui-review-2026-10-06.md UIR-34, wireframe §4.4; Sensors & coverage before
//! DEC-212): the service's build, protocol and uptime, the collector's own cost and database size (`Diagnostics`),
//! the counters of the wire v3 `Health` request (failed writes, dropped analytics seconds, refused reports,
//! frame-timing losses, free pages), and the configuration flag (the window's dropped live frames are About's
//! Diagnostics card). Over protocol 2 the counters are replaced by the
//! "older service" sentence. Not shown yet: database growth per day and gaps of the last 7 days by cause (they need
//! a stored history the wire does not carry).
//!
//! The page asks for `Health` while it is shown, at most every [`ASK_EVERY_US`], and over protocol 5 for
//! `AdviceStatus`: how long the service's last Advice evaluation took, part by part (ADVICE-BG).

use crate::ui::app::App;
use crate::ui::format::with_unit;
use crate::ui::source::{Command, older_service};
use crate::ui::widgets;
use eframe::egui;
use perfy_model::time::Timestamp;
use perfy_wire::health::HealthReply;

/// Shortest time between two `Health` requests, µs (the session's refresh period).
pub const ASK_EVERY_US: i64 = 5_000_000;
/// What the "older service" sentence names.
pub const WHAT: &str = "The health section";

fn asked_id() -> egui::Id {
    egui::Id::unique("sensors-health-asked")
}

/// Asks for the counters when the last request is older than [`ASK_EVERY_US`] on the UI clock, or went over another
/// connection (BC-1210: a new connection has no counters yet, and the previous request's time says nothing about it).
fn ask(ui: &egui::Ui, app: &mut App) {
    let now = app.clock.now_utc();
    let on = app.model.connected_at;
    let last: Option<(Option<Timestamp>, Timestamp)> = ui.ctx().data(|d| d.get_temp(asked_id()));
    if last.is_some_and(|(was_on, t)| was_on == on && now.micros_since(t).abs() < ASK_EVERY_US) {
        return;
    }
    ui.ctx().data_mut(|d| d.insert_temp(asked_id(), (on, now)));
    app.send(Command::Health);
    if let crate::ui::model::Connection::Connected { ack, .. } = &app.model.connection
        && older_service(ack, 5, WHAT).is_none()
    {
        app.send(Command::AdviceStatus);
    }
}

/// The Advice evaluation line of an `AdviceStatus` answer (ADVICE-BG): "Advice evaluation: last took 4.2 s
/// (slowest part: memory (D4), 2.1 s); result computed 3 min ago". Part names are server text, escaped.
pub fn advice_line(
    a: &perfy_wire::advice::AdviceStatusReply,
    p: &crate::ui::format::FormatProfile,
    now: Timestamp,
) -> String {
    use perfy_wire::advice::EvaluationOutcome;
    // Item 623 (R-B-08): Settings' Duration unit (µs below 1 ms, ms below 1 s, s from 1 s); one decimal of a second
    // wrote an evaluation of 20 ms as "0.0 s".
    let secs = |us: u64| p.quantity(perfy_model::units::Unit::Second, "", us as f64 / 1e6);
    let last = match &a.last {
        None if a.running => "the first one is running".to_owned(),
        None => "none yet".to_owned(),
        Some(l) => {
            let ended = match l.outcome {
                EvaluationOutcome::Done => "took",
                EvaluationOutcome::Failed => "failed after",
                EvaluationOutcome::DeadlinePassed => "was stopped at its deadline after",
                EvaluationOutcome::Stopped => "was stopped with the service after",
            };
            let slowest = l
                .parts
                .iter()
                .max_by_key(|part| part.us)
                .filter(|part| part.us >= SLOWEST_FROM_US)
                .map(|part| {
                    format!(
                        " (slowest part: {}, {})",
                        perfy_model::sanitize::text(part.name.as_str(), 64),
                        secs(part.us)
                    )
                })
                .unwrap_or_default();
            format!("last {ended} {}{slowest}", secs(l.total_us))
        }
    };
    let result = a.computed_at.map_or_else(
        || "no result yet".to_owned(),
        |t| {
            format!(
                "result computed {} ago",
                p.duration(now.micros_since(t).max(0) as f64 / 1e6)
            )
        },
    );
    format!("Advice evaluation: {last}; {result}")
}

/// The accessible name of the line of the service's settings file.
pub const SETTINGS_FILE: &str = "Service settings file";

/// The shortest part time that the Advice evaluation line names as its slowest part (1 ms): below it, a part's
/// share of the time says nothing.
pub const SLOWEST_FROM_US: u64 = 1_000;

/// The logical processors of this machine: from the catalogue's CPU entities, else from the OS.
pub(crate) fn logical_processors(app: &App) -> usize {
    let topology = crate::ui::cpu_view::Topology::from_keys(
        app.model
            .series
            .values()
            .map(|s| s.desc.key.entity.as_str()),
    );
    match topology.logical_count() {
        0 => std::thread::available_parallelism().map_or(1, usize::from),
        n => n,
    }
}

/// The collector's share of the machine's CPU time in percent: one decimal from 0.1 %, two below, and "below
/// 0.01 %" under that, so that a running collector never reads 0.0 % (BC-321).
pub fn cpu_share(p: &crate::ui::format::FormatProfile, share: f64) -> String {
    if share >= 0.1 {
        with_unit(&p.number(share, 1), "%")
    } else if share >= 0.01 {
        with_unit(&p.number(share, 2), "%")
    } else {
        format!("below {}", with_unit(&p.number(0.01, 2), "%"))
    }
}

/// The collector's CPU on the "Perfy health" card (LE-21): its share of the machine over the awake time of this
/// connection ("Collector CPU 0.31 % of the whole CPU over the last 12 min", worded as the "Of the whole CPU"
/// column of "Perfy's own cost", item 623, R-B-09; a sleep starts the measurement again,
/// [`crate::ui::model::Model::collector_cpu`]), "measured after 30 s of this connection" before that, and a dash for
/// a source without CPU figures (a trace). The share since the service started counted every sleep in its uptime.
pub fn collector_cpu_text(
    p: &crate::ui::format::FormatProfile,
    model: &crate::ui::model::Model,
    logical: usize,
) -> String {
    let none = "Collector CPU \u{2013}".to_owned();
    let Some(d) = &model.diagnostics else {
        return none;
    };
    if d.process_cpu_time_us == 0 || d.uptime_us == 0 {
        return none;
    }
    match model.collector_cpu() {
        Some((per_processor, over_us)) => format!(
            "Collector CPU {} of the whole CPU over the last {}",
            cpu_share(p, per_processor / logical.max(1) as f64 * 100.0),
            p.duration((over_us / 1_000_000) as f64)
        ),
        None => format!(
            "Collector CPU measured after {} of this connection",
            p.duration((crate::ui::model::CPU_SHARE_AFTER_US / 1_000_000) as f64)
        ),
    }
}

/// The counter lines of a `Health` answer: (accessible name, text).
pub fn counter_lines(
    h: &HealthReply,
    p: &crate::ui::format::FormatProfile,
) -> Vec<(&'static str, String)> {
    let n = |v: u64| p.number(v as f64, 0);
    let store = if h.disk_full {
        "Writes failed: the disk is full, samples are kept in memory".to_owned()
    } else if h.store_error {
        // Item 496 (W-13): the log's place, which only administrators can open, rather than "see the service log".
        "Writes failed: Perfy's service could not save readings; the cause is in its log, in \
         C:\\ProgramData\\Perfy\\logs, which an administrator can open"
            .to_owned()
    } else {
        "Writes Ok".to_owned()
    };
    let mut out = vec![("Health writes", store)];
    if let Some(a) = h.analytics {
        out.push((
            "Health analytics",
            format!(
                "Workload analysis: seconds left out because the analysis fell behind {}, labels not saved {}, \
                 foreground applications not used (no matching process in the agent's session) {}, games kept out \
                 of frame capture {}",
                n(a.dropped),
                n(a.errors),
                n(a.foreground_refused),
                n(a.targets_refused)
            ),
        ));
    }
    if let Some(f) = h.frame_timing {
        out.push((
            "Health frame timing",
            format!(
                "Frame capture: games that exited while captured {}, frame rows dropped (game not \
                 confirmed) {}, capture stops that failed {}",
                n(f.targets_gone),
                n(f.unconfirmed),
                n(f.session_stop_failures)
            ),
        ));
    }
    if let Some(pages) = h.pages
        && pages.page_count > 0
    {
        // The database's size is the Storage card's (BC-322); here only its reusable share.
        out.push((
            "Health pages",
            format!(
                "Free space inside the database {} ({}), reused before the file grows",
                p.storage_size(pages.freelist_count.saturating_mul(pages.page_size)),
                with_unit(
                    &p.number(
                        pages.freelist_count as f64 / pages.page_count as f64 * 100.0,
                        1
                    ),
                    "%"
                )
            ),
        ));
    }
    out
}

/// 487 (R475-F3): the line that names the data trees setup set aside (`LocalFacts::set_aside`, full paths, and how
/// many more there are, R475b-2), `None` when there is none. Setup moves the data folder aside, untouched, when its
/// permissions are not exactly Perfy's at an install or upgrade, and the service starts with an empty store, so the
/// history in it would otherwise be lost from view without a word.
pub fn set_aside_text(found: &crate::ui::local::SetAside) -> Option<String> {
    if found.paths.is_empty() {
        return None;
    }
    let (subject, it) = if found.paths.len() == 1 && found.more == 0 {
        ("It holds", "it")
    } else {
        ("They hold", "them")
    };
    let more = if found.more > 0 {
        format!(" and {} more", found.more)
    } else {
        String::new()
    };
    Some(format!(
        "Recorded data set aside by setup: {}{more}. {subject} history that Perfy does not show: setup moved the \
         data folder aside because its permissions had been changed. To free the space once you no longer need \
         that history, delete {it} in File Explorer; Windows asks for administrator approval.",
        found.paths.join(", ")
    ))
}

/// The Perfy health card (one call from `sensors::about_cards`).
pub fn show(ui: &mut egui::Ui, app: &mut App) {
    let older = match &app.model.connection {
        crate::ui::model::Connection::Connected { ack, .. } => Some(older_service(ack, 3, WHAT)),
        _ => None,
    };
    if let Some(None) = older {
        ask(ui, app);
    }
    let p = app.profile.clone();
    crate::ui::pages::sensors::page_card(ui, "Perfy health", |ui| {
        if let Some(d) = &app.model.diagnostics {
            widgets::named_value(
                ui,
                "Health service",
                &format!(
                    "Service {}, protocol {}, up {}",
                    d.build_id.as_str(),
                    d.proto_version,
                    p.duration(d.uptime_us as f64 / 1e6)
                ),
                false,
            );
            // Zero is what a source without these figures sends (a trace): shown as a dash.
            let dash = || "\u{2013}".to_owned();
            let cpu = collector_cpu_text(&p, &app.model, logical_processors(app));
            let working_set = if d.working_set_bytes > 0 {
                p.quantity(
                    perfy_model::units::Unit::Byte,
                    "self.mem.working_set",
                    d.working_set_bytes as f64,
                )
            } else {
                dash()
            };
            widgets::named_value(
                ui,
                "Health collector",
                &format!("{cpu}, working set {working_set}"),
                false,
            );
        }
        match (&older, &app.model.health) {
            (Some(Some(text)), _) => {
                widgets::named_value(ui, "Health counters", text, false);
            }
            (_, Some((Ok(h), _))) => {
                for (name, text) in counter_lines(h, &p) {
                    widgets::named_value(ui, name, &text, false);
                }
            }
            (_, Some((Err(e), _))) => {
                widgets::named_value(
                    ui,
                    "Health counters",
                    &e.page_text("The health counters could not be loaded"),
                    false,
                );
            }
            (_, None) => {
                widgets::named_value(ui, "Health counters", "Waiting for the counters", false);
            }
        }
        if let Some(text) = app
            .local_facts
            .as_ref()
            .and_then(|f| set_aside_text(&f.set_aside))
        {
            widgets::named_value(ui, "Health data set aside", &text, false);
        }
        if let Some(Ok(a)) = &app.model.advice_status {
            let line = advice_line(a, &p, app.clock.now_utc());
            widgets::named_value(ui, "Health advice", &line, false);
        }
        // The sentence itself is the Sources card's (`sensors::CONFIG_REJECTED`, LUI-48). The window's dropped live
        // frames are the Diagnostics card's, on the same page since DEC-212 (one statement per page).
        let config = match &*app.model.status {
            Some(s) if s.config_error => {
                "Service settings file rejected (the Sources card below says what the service does)"
            }
            Some(_) => "Configuration Ok",
            None => "Configuration not known yet",
        };
        // Item 623 (R-B-20): the node holds the state of the service's settings file, not of the window.
        widgets::named_value(ui, SETTINGS_FILE, config, false);
    });
    ui.add_space(8.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_wire::advice::{
        AdviceStatusReply, EvaluationLine, EvaluationOutcome, Line, PartTime,
    };

    /// ADVICE-BG: the line names the last evaluation's total, its slowest part and the result's age.
    #[test]
    fn the_advice_line_names_the_total_the_slowest_part_and_the_age() {
        let now = Timestamp::from_secs(1_791_115_200);
        let part = |name: &str, us| PartTime {
            name: Line(name.to_owned()),
            us,
        };
        let a = AdviceStatusReply {
            computed_at: Some(Timestamp::from_secs(1_791_115_200 - 180)),
            running: false,
            evaluations: 2,
            last: Some(EvaluationLine {
                started: Timestamp::from_secs(1_791_115_200 - 185),
                total_us: 4_210_000,
                outcome: EvaluationOutcome::Done,
                parts: vec![
                    part("cross scan", 1_500_000),
                    part("memory (D4)", 2_100_000),
                ],
                error: None,
            }),
        };
        let line = advice_line(&a, &crate::ui::format::FormatProfile::en_us(), now)
            .replace(['\u{a0}', '\u{202f}'], " ");
        assert!(
            line.starts_with("Advice evaluation: last took 4.2 s (slowest part: memory (D4), 2.1 s); result computed 3"),
            "{line}"
        );
    }

    /// Item 623 (R-B-08): a 20 ms evaluation reads in Settings' Duration unit, not "0.0 s", and a slowest part under
    /// 1 ms is not named.
    #[test]
    fn a_short_evaluation_reads_in_the_duration_unit() {
        let now = Timestamp::from_secs(1_791_115_200);
        let part = |us| PartTime {
            name: Line("catalogue, inventory and changes".to_owned()),
            us,
        };
        let line_of = |total_us, part_us| {
            let a = AdviceStatusReply {
                computed_at: None,
                running: false,
                evaluations: 1,
                last: Some(EvaluationLine {
                    started: now,
                    total_us,
                    outcome: EvaluationOutcome::Done,
                    parts: vec![part(part_us)],
                    error: None,
                }),
            };
            advice_line(&a, &crate::ui::format::FormatProfile::en_us(), now)
                .replace(['\u{a0}', '\u{202f}'], " ")
        };
        let line = line_of(20_000, 15_000);
        assert!(
            line.starts_with(
                "Advice evaluation: last took 20.0 ms (slowest part: catalogue, inventory and changes, 15.0 ms)"
            ),
            "{line}"
        );
        let line = line_of(900, 600);
        assert!(
            line.starts_with("Advice evaluation: last took 900 µs;"),
            "{line}"
        );
    }

    fn set_aside(paths: &[&str], more: usize) -> crate::ui::local::SetAside {
        crate::ui::local::SetAside {
            paths: paths.iter().map(|p| (*p).to_owned()).collect(),
            more,
        }
    }

    /// 487: one set-aside tree is "it", several "them", none gives no line.
    #[test]
    fn the_set_aside_line_names_each_tree() {
        assert_eq!(set_aside_text(&set_aside(&[], 0)), None);
        let one = set_aside_text(&set_aside(&[r"C:\ProgramData\Perfy.quarantine-a"], 0)).unwrap();
        assert!(
            one.starts_with(
                r"Recorded data set aside by setup: C:\ProgramData\Perfy.quarantine-a. It holds"
            ),
            "{one}"
        );
        assert!(
            one.ends_with("delete it in File Explorer; Windows asks for administrator approval."),
            "{one}"
        );
        let two = set_aside_text(&set_aside(&["a", "b"], 0)).unwrap();
        assert!(two.contains(": a, b. They hold"), "{two}");
        assert!(two.contains("delete them"), "{two}");
    }

    /// Regression (R475b-2): trees past the listed ones are counted ("and 3 more"), and one listed with more is
    /// "them". Before, the line named the listed ones only, as if they were all.
    #[test]
    fn the_set_aside_line_counts_the_trees_it_does_not_name() {
        let line = set_aside_text(&set_aside(&["a"], 3)).unwrap();
        assert!(line.contains(": a and 3 more. They hold"), "{line}");
        assert!(line.contains("delete them"), "{line}");
    }

    /// 487: the window lists only the names setup gives, next to the data folder.
    #[test]
    fn the_window_lists_the_trees_setup_set_aside() {
        let dir = std::env::temp_dir().join(format!("perfy-ui-set-aside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Perfy")).unwrap();
        std::fs::create_dir(dir.join("Perfy.quarantine-old")).unwrap();
        assert_eq!(crate::ui::local::set_aside_in(&dir), set_aside(&[], 0));
        let name = "Perfy.quarantine-20261206T120000Z-0123456789abcdef";
        std::fs::create_dir(dir.join(name)).unwrap();
        let path = dir.join(name).display().to_string();
        assert_eq!(
            crate::ui::local::set_aside_in(&dir),
            set_aside(&[path.as_str()], 0)
        );
        for i in 0..crate::ui::local::SET_ASIDE_LISTED {
            std::fs::create_dir(dir.join(format!("Perfy.quarantine-19700101T000000Z-{i:016x}")))
                .unwrap();
        }
        let found = crate::ui::local::set_aside_in(&dir);
        assert_eq!(found.paths.len(), crate::ui::local::SET_ASIDE_LISTED);
        assert_eq!(found.paths.last(), Some(&path));
        assert_eq!(found.more, 1);
        assert_eq!(
            crate::ui::local::set_aside_in(&dir.join("absent")),
            set_aside(&[], 0)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
