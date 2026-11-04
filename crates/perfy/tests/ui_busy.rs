//! A query that times out is not a lost connection (BUSY-BANNER, DEC-119, item 23 on the window side): the window says
//! "The service is busy (a query timed out)" in the warning colour, without the red banner of a stopped service, keeps
//! the live values and the pages as they are, and the session asks again on its backoff. Driven through the real
//! session and the real pages, in both themes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use perfy::ui::app::{App, BUSY_NOTICE, BUSY_TEXT};
use perfy::ui::model::Connection;
use perfy::ui::pages::now::BUSY_WAITING;
use perfy::ui::source::trace::TraceSource;
use perfy::ui::source::{DataSource, ErrorKind, Event, SourceError, TopProcesses};
use perfy_model::time::Timestamp;
use perfy_wire::ui::{
    CatalogReply, DiagnosticsReply, HelloAck, InventorySnapshot, Push, SeriesData, SeriesQuery,
    SeriesSelection, StatusReply,
};
use std::time::Duration;

/// The committed trace whose series queries never answer in time: a machine at full load.
struct Overloaded(TraceSource);

impl DataSource for Overloaded {
    fn describe(&self) -> String {
        self.0.describe()
    }
    fn connect(&mut self) -> Result<HelloAck, SourceError> {
        self.0.connect()
    }
    fn disconnect(&mut self) {
        self.0.disconnect();
    }
    fn status(&mut self) -> Result<StatusReply, SourceError> {
        self.0.status()
    }
    fn diagnostics(&mut self) -> Result<DiagnosticsReply, SourceError> {
        self.0.diagnostics()
    }
    fn catalog(&mut self, epoch: u64) -> Result<CatalogReply, SourceError> {
        self.0.catalog(epoch)
    }
    fn inventory(&mut self) -> Result<Option<InventorySnapshot>, SourceError> {
        self.0.inventory()
    }
    fn query_series(&mut self, _: &SeriesQuery) -> Result<SeriesData, SourceError> {
        Err(SourceError::new(ErrorKind::Timeout, "no answer in time"))
    }
    fn subscribe(&mut self, s: SeriesSelection) -> Result<u64, SourceError> {
        self.0.subscribe(s)
    }
    fn next_push(&mut self, t: Duration) -> Result<Option<(u64, Push)>, SourceError> {
        self.0.next_push(t)
    }
    fn top_processes(&mut self) -> Result<Option<TopProcesses>, SourceError> {
        self.0.top_processes()
    }
    fn advice(
        &mut self,
        at: Option<Timestamp>,
    ) -> Result<perfy_wire::advice::AdviceReply, SourceError> {
        self.0.advice(at)
    }
    fn compare(
        &mut self,
        r: &perfy_wire::advice::CompareRequest,
    ) -> Result<perfy_wire::advice::CompareReply, SourceError> {
        self.0.compare(r)
    }
}

fn overloaded(look: Look) -> Harness<'static, App> {
    let source = Overloaded(trace_source());
    source_harness(source, look)
}

fn no_red_banner(h: &Harness<'static, App>) {
    assert!(h.query_by_label("Disconnected banner").is_none());
    assert!(h.query_by_label("Disconnected heading").is_none());
    assert!(matches!(
        h.state().model.connection,
        Connection::Connected { .. }
    ));
}

/// The pages query, the queries time out, and the window says the service is busy: the notice with its countdown, the
/// top bar "Service busy" in the warning colour, no red banner, the page not dimmed, the live values still shown.
#[test]
fn a_query_that_times_out_shows_the_busy_notice_and_keeps_the_values_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = overloaded(look);
        let load = value_of(&h, "CPU package 0: Load");
        assert_ne!(load, "\u{2013}");
        assert!(h.query_by_label(BUSY_NOTICE).is_none(), "no notice yet");
        open(&mut h, "Measurements");
        h.run_steps(4);
        let notice = h
            .get_by_role_and_label(egui::accesskit::Role::Unknown, BUSY_NOTICE)
            .value()
            .unwrap_or_default();
        assert!(notice.starts_with(BUSY_TEXT), "{notice}");
        assert_eq!(BUSY_TEXT, "The service is busy (a query timed out)");
        assert!(value_of(&h, "Connection").starts_with("Service busy"));
        no_red_banner(&h);
        assert!((h.state().page_opacity() - 1.0).abs() < f32::EPSILON);
        assert!(h.state().model.live_values_shown());
        // The side bar's entry (History's range bar has a "Now" button too).
        h.query_all_by_label("Now")
            .next()
            .expect("the side bar entry")
            .click();
        h.run();
        assert_eq!(
            value_of(&h, "CPU package 0: Load"),
            load,
            "the values stay (aged), not dashes"
        );
        assert!(h.query_by_label(BUSY_NOTICE).is_some());
    }
}

/// "Try again now" asks the session to open the pipe again at once; the notice goes away when the service answers and
/// comes back if it does not.
#[test]
fn try_again_now_reconnects_without_a_red_banner_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = overloaded(look);
        open(&mut h, "Measurements");
        h.run_steps(4);
        assert!(h.query_by_label(BUSY_NOTICE).is_some());
        h.get_by_label("Try again now").click();
        h.run_steps(4);
        no_red_banner(&h);
        assert!(
            h.query_by_label(BUSY_NOTICE).is_some(),
            "the queries still time out"
        );
    }
}

/// The notice is not shown for a stopped service, whose banner stays red; and a connection made again clears it.
#[test]
fn the_busy_notice_ends_with_the_connection_state_in_both_themes() {
    for look in [DARK, LIGHT] {
        let mut h = source_harness(trace_source(), look);
        let now = h.state().model.latest_tick;
        assert!(now.is_some());
        h.state_mut().model.apply(Event::Busy {
            error: SourceError::new(ErrorKind::Timeout, "no answer"),
            retry_in: Duration::from_secs(3),
        });
        h.run();
        assert!(h.query_by_label(BUSY_NOTICE).is_some());
        h.state_mut().model.apply(Event::Disconnected {
            error: SourceError::new(ErrorKind::NotRunning, "os error 2"),
            retry_in: Duration::from_secs(1),
        });
        h.run();
        assert!(h.query_by_label(BUSY_NOTICE).is_none());
        assert!(h.query_by_label("Disconnected banner").is_some());
    }
}
/// The committed trace whose status refresh never answers in time: the diagnostics read the stored totals, which is
/// slow while the disk is at full load (LE-24).
struct SlowRefresh(TraceSource);

impl DataSource for SlowRefresh {
    fn describe(&self) -> String {
        self.0.describe()
    }
    fn connect(&mut self) -> Result<HelloAck, SourceError> {
        self.0.connect()
    }
    fn disconnect(&mut self) {
        self.0.disconnect();
    }
    fn status(&mut self) -> Result<StatusReply, SourceError> {
        self.0.status()
    }
    fn diagnostics(&mut self) -> Result<DiagnosticsReply, SourceError> {
        Err(SourceError::new(ErrorKind::Timeout, "no answer in time"))
    }
    fn catalog(&mut self, epoch: u64) -> Result<CatalogReply, SourceError> {
        self.0.catalog(epoch)
    }
    fn inventory(&mut self) -> Result<Option<InventorySnapshot>, SourceError> {
        self.0.inventory()
    }
    fn query_series(&mut self, q: &SeriesQuery) -> Result<SeriesData, SourceError> {
        self.0.query_series(q)
    }
    fn subscribe(&mut self, s: SeriesSelection) -> Result<u64, SourceError> {
        self.0.subscribe(s)
    }
    fn next_push(&mut self, t: Duration) -> Result<Option<(u64, Push)>, SourceError> {
        self.0.next_push(t)
    }
    fn top_processes(&mut self) -> Result<Option<TopProcesses>, SourceError> {
        self.0.top_processes()
    }
    fn advice(
        &mut self,
        at: Option<Timestamp>,
    ) -> Result<perfy_wire::advice::AdviceReply, SourceError> {
        self.0.advice(at)
    }
    fn compare(
        &mut self,
        r: &perfy_wire::advice::CompareRequest,
    ) -> Result<perfy_wire::advice::CompareReply, SourceError> {
        self.0.compare(r)
    }
}

/// LE-24: a status refresh that times out while the window connects keeps the pipe and the live subscription: Now
/// shows the live values under the busy notice, not "No sample after 10 s"; before the first sample, Now says the
/// service is busy and the values follow. In both themes.
#[test]
fn live_values_flow_while_the_status_refresh_times_out_in_both_themes() {
    for look in [DARK, LIGHT] {
        let h = source_harness(SlowRefresh(trace_source()), look);
        assert_ne!(value_of(&h, "CPU package 0: Load"), "\u{2013}");
        assert!(h.query_by_label(BUSY_NOTICE).is_some());
        assert!(!has_value(&h, "Now status"));
        no_red_banner(&h);
        let before_first = fixture_trace().frames[0]
            .tick
            .checked_add_micros(-1_000_000)
            .expect("in range");
        let h = source_harness(SlowRefresh(fixture_source().with_now(before_first)), look);
        assert_eq!(value_of(&h, "Now status"), BUSY_WAITING);
        assert!(h.query_by_label("Open Sensors & coverage").is_none());
        no_red_banner(&h);
    }
}
