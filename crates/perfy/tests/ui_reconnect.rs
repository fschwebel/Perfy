//! A reconnection never shows the previous connection's data or clock as an age (bug class BC-1210, RECONNECT-STALE):
//! the service replays its 15-minute live ring from the oldest frame on every new subscription, so for the first
//! seconds the newest frame the window holds is minutes old. Those seconds read "waiting for data", not "label stale
//! (435 s)" or "stale: no sample for 7 min". Driven through the real session, the real pages and the Settings
//! "Reconnect" button, in both themes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use perfy::ui::app::{App, AppConfig};
use perfy::ui::prefs::Prefs;
use perfy::ui::source::session::InlineFeed;
use perfy::ui::source::trace::TraceSource;
use perfy::ui::source::{DataSource, SourceError, TopProcesses};
use perfy_model::frame::{Sample, SampleFlags};
use perfy_model::identity::{EntityKey, SeriesId};
use perfy_model::time::{ManualClock, Timestamp};
use perfy_replay::trace::{Trace, TraceSeries};
use perfy_wire::ui::{
    CatalogReply, DiagnosticsReply, HelloAck, InventorySnapshot, Push, SeriesData, SeriesQuery,
    SeriesSelection, StatusReply,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// The committed trace served as a real service serves a new subscription: the backlog oldest first, at the pace of
/// the test, which lets `allowed` pushes through.
struct Backlog {
    inner: TraceSource,
    allowed: Arc<AtomicUsize>,
}

impl DataSource for Backlog {
    fn describe(&self) -> String {
        self.inner.describe()
    }
    fn connect(&mut self) -> Result<HelloAck, SourceError> {
        self.inner.connect()
    }
    fn disconnect(&mut self) {
        self.inner.disconnect();
    }
    fn status(&mut self) -> Result<StatusReply, SourceError> {
        self.inner.status()
    }
    fn diagnostics(&mut self) -> Result<DiagnosticsReply, SourceError> {
        self.inner.diagnostics()
    }
    fn catalog(&mut self, epoch: u64) -> Result<CatalogReply, SourceError> {
        self.inner.catalog(epoch)
    }
    fn inventory(&mut self) -> Result<Option<InventorySnapshot>, SourceError> {
        self.inner.inventory()
    }
    fn query_series(&mut self, q: &SeriesQuery) -> Result<SeriesData, SourceError> {
        self.inner.query_series(q)
    }
    fn subscribe(&mut self, s: SeriesSelection) -> Result<u64, SourceError> {
        self.inner.subscribe(s)
    }
    fn next_push(&mut self, t: Duration) -> Result<Option<(u64, Push)>, SourceError> {
        let left = self.allowed.load(Ordering::SeqCst);
        if left == 0 {
            return Ok(None);
        }
        let push = self.inner.next_push(t)?;
        if push.is_some() && left != usize::MAX {
            self.allowed.store(left - 1, Ordering::SeqCst);
        }
        Ok(push)
    }
    fn top_processes(&mut self) -> Result<Option<TopProcesses>, SourceError> {
        self.inner.top_processes()
    }
    fn advice(
        &mut self,
        at: Option<Timestamp>,
    ) -> Result<perfy_wire::advice::AdviceReply, SourceError> {
        self.inner.advice(at)
    }
    fn compare(
        &mut self,
        r: &perfy_wire::advice::CompareRequest,
    ) -> Result<perfy_wire::advice::CompareReply, SourceError> {
        self.inner.compare(r)
    }
}

/// The committed trace with a limited-by-GPU label on every frame of its last group (the classifier writes one a
/// second), so a replay of any part of it holds a label.
fn labelled_every_second() -> Trace {
    let mut t = trace();
    let group = t.frames.last().expect("frames").group;
    let gpu = t
        .header
        .series
        .iter()
        .map(|s| s.desc.key.entity.clone())
        .find(|k| k.kind() == "gpu")
        .expect("a GPU in the trace");
    let first = t
        .header
        .series
        .iter()
        .map(|s| s.id.0)
        .max()
        .expect("series")
        + 1;
    let values: [(&str, Option<EntityKey>, f64); 5] = [
        ("label.state", None, 2.0),
        ("label.workload", None, 2.0),
        ("label.confidence", None, 0.8),
        ("label.reason", None, 1.0),
        ("label.role.gpu", Some(gpu), 3.0),
    ];
    let mut added = Vec::new();
    for (id, (metric, entity, value)) in (first..).zip(values) {
        let entity = entity.unwrap_or_else(|| EntityKey::parse("sys").expect("entity key"));
        let desc = perfy_model::metrics::desc(metric, entity, "analytics").expect("catalogued");
        t.header.series.push(TraceSeries {
            id: SeriesId(id),
            group,
            desc,
        });
        added.push((SeriesId(id), value));
    }
    for frame in t.frames.iter_mut().filter(|f| f.group == group) {
        for (id, value) in &added {
            frame.samples.push((
                *id,
                Sample {
                    value: Some(*value),
                    flags: SampleFlags::NONE,
                },
            ));
        }
    }
    t
}

/// A harness over [`Backlog`] with the clock at the trace's end, as the other shell tests have it.
fn backlog_harness(look: Look) -> (Harness<'static, App>, Arc<AtomicUsize>, Arc<ManualClock>) {
    let allowed = Arc::new(AtomicUsize::new(usize::MAX));
    let source = Backlog {
        inner: TraceSource::new(labelled_every_second()),
        allowed: allowed.clone(),
    };
    let clock = Arc::new(ManualClock::new(last_tick(&trace())));
    let app = App::new(AppConfig {
        feed: Box::new(InlineFeed::with_clock(source, clock.clone())),
        clock: clock.clone(),
        zone: zone(),
        prefs_store: None,
        prefs: Prefs {
            theme: look.theme,
            number_style: look.numbers,
        },
        local: Box::new(perfy::ui::local::FixedLocal::default()),
        endpoint: None,
        reconnector: None,
    });
    let mut h = harness(app);
    h.run();
    (h, allowed, clock)
}

fn workload(h: &Harness<'static, App>) -> String {
    value_of(h, perfy::ui::app::LIMITER_LINE)
}

/// Clicks About, Reconnect and draws until the session has opened the connection again.
fn click_reconnect(h: &mut Harness<'static, App>) {
    open(h, "About");
    // Below the fold of the 900-point window (DEC-174's sizes), as a user scrolls to it.
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Reconnect")
        .scroll_to_me();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Reconnect")
        .click();
    h.run();
}

#[test]
fn the_label_is_current_before_any_reconnection() {
    for look in [DARK, LIGHT] {
        let (h, _, _) = backlog_harness(look);
        let text = workload(&h);
        assert!(text.starts_with("Workload: Gaming"), "{text}");
    }
}

/// The reported bug: Settings, Reconnect showed "label stale (435 s)" in the top bar while the ring was replayed.
#[test]
fn reconnect_does_not_show_a_stale_label_while_the_ring_is_replayed() {
    for look in [DARK, LIGHT] {
        let (mut h, allowed, _) = backlog_harness(look);
        allowed.store(5, Ordering::SeqCst);
        click_reconnect(&mut h);
        let text = workload(&h);
        assert!(!text.contains("stale"), "{text}");
        assert_eq!(text, "Waiting for the classifier");
        // The replay reaches the present: the label is back, current.
        allowed.store(usize::MAX, Ordering::SeqCst);
        h.run();
        let text = workload(&h);
        assert!(text.starts_with("Workload: Gaming"), "{text}");
    }
}

/// Every age on Now follows: the limiter line, "As of", and the values' freshness ("stale: no sample for ...").
#[test]
fn reconnect_shows_no_age_anywhere_on_now_while_the_ring_is_replayed() {
    for look in [DARK, LIGHT] {
        let (mut h, allowed, _) = backlog_harness(look);
        allowed.store(5, Ordering::SeqCst);
        click_reconnect(&mut h);
        open(&mut h, "Now");
        assert!(h.state().model.waiting_for_data());
        assert_eq!(
            value_of(&h, perfy::ui::app::NOW_LIMITER_LINE),
            "Waiting for the classifier"
        );
        let as_of = value_of(&h, "As of");
        assert!(!as_of.contains("ago"), "{as_of}");
        assert!(as_of.starts_with("Waiting"), "{as_of}");
        assert!(
            h.query_all_by_label_contains("stale").next().is_none(),
            "no stale text"
        );
        allowed.store(usize::MAX, Ordering::SeqCst);
        h.run();
        assert!(!h.state().model.waiting_for_data());
        assert!(value_of(&h, "As of").contains("ago"));
    }
}

/// LC-15: the session line keeps one line while the ring is replayed: Game Mode and Interactive read a dash (or their
/// value), not "waiting for data" twice, which wrapped the line and moved the tiles down.
#[test]
fn the_session_line_does_not_wrap_while_the_ring_is_replayed() {
    for look in [DARK, LIGHT] {
        let (mut h, allowed, _) = backlog_harness(look);
        let top = |h: &Harness<'static, App>| h.get_by_label("Show the CPU card").rect().top();
        let before = top(&h);
        allowed.store(5, Ordering::SeqCst);
        click_reconnect(&mut h);
        open(&mut h, "Now");
        assert!(h.state().model.waiting_for_data());
        // The agent's source is Ok but has sent nothing since the connection: it reads "waiting for data" in the
        // reasons of Now's cards; the session line reads a dash.
        {
            let status = h.state_mut().model.status.as_mut().expect("a status");
            status.sources.retain(|e| e.source.as_str() != "agent");
            status.sources.push(perfy_wire::ui::SourceEntry {
                source: perfy_model::identity::SourceName::new("agent").expect("name"),
                status: perfy_model::status::SourceStatus::Ok,
            });
        }
        h.step();
        assert!(h.state().model.waiting_for_data());
        for name in ["Game Mode", "Interactive"] {
            assert_eq!(value_of(&h, name), "\u{2013}", "{name}");
        }
        assert!(
            top(&h) <= before + 0.5,
            "the tiles did not move down: {} against {before}",
            top(&h)
        );
    }
}

/// The wait is bounded: a stream that never catches up is reported as stale again after the first seconds.
#[test]
fn a_replay_that_never_catches_up_reads_stale_after_the_start_up_window() {
    let (mut h, allowed, clock) = backlog_harness(DARK);
    allowed.store(5, Ordering::SeqCst);
    click_reconnect(&mut h);
    assert!(h.state().model.waiting_for_data());
    clock.advance_micros(11_000_000);
    h.run();
    assert!(!h.state().model.waiting_for_data());
    assert!(workload(&h).contains("stale"), "{}", workload(&h));
}

/// The health counters of About belong to a connection: a request made within the last 5 s over the
/// previous connection does not keep the new connection from asking (it showed no counters for up to 5 s).
#[test]
fn a_new_connection_asks_for_the_health_counters_at_once() {
    let (mut h, _, clock) = backlog_harness(DARK);
    open(&mut h, "About");
    h.run();
    assert!(h.state().model.health.is_some(), "asked on the first view");
    clock.advance_micros(1_000_000);
    click_reconnect(&mut h);
    assert!(
        h.state().model.health.is_none(),
        "a new connection clears it"
    );
    open(&mut h, "About");
    h.run();
    assert!(h.state().model.health.is_some(), "asked again, same second");
}

/// A stall after the window caught up is not hidden: the label reads stale as before.
#[test]
fn a_stall_after_the_replay_caught_up_still_reads_stale() {
    let (mut h, _, clock) = backlog_harness(DARK);
    click_reconnect(&mut h);
    assert!(!h.state().model.waiting_for_data());
    clock.advance_micros(6_000_000);
    h.run();
    assert!(workload(&h).contains("stale (6"), "{}", workload(&h));
}
