//! AGENT-AUTOSTART (DEC-180): a window opened on the installed service, whose first status says no agent runs in
//! this session, starts the agent once by itself while the agent starts at sign-in; it starts nothing when an
//! agent runs, when the agent is turned off in Windows' Startup apps, on a console host or the in-memory trace, and
//! when an agent ends while the window is open. Driven through the real window with an injected `FixedLocal` (no
//! test starts a program) and a source whose status the test changes, in both themes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use perfy::ui::agent_session::AgentSession;
use perfy::ui::app::{AUTOSTART_FAILED, AUTOSTARTED, App, AppConfig};
use perfy::ui::local::FixedLocal;
use perfy::ui::pages::sensors::START_AGENT as START;
use perfy::ui::source::DataSource;
use perfy::ui::source::pipe::Endpoint;
use perfy::ui::source::session::InlineFeed;
use perfy_model::time::ManualClock;
use perfy_wire::ui::{ServiceState, StatusReply};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

fn status(no_agent: bool) -> StatusReply {
    StatusReply {
        state: ServiceState::Running,
        config_error: false,
        no_agent_in_session: no_agent,
        sources: Vec::new(),
    }
}

/// A trace source whose status the test changes (the session reads it at each refresh).
struct Switchable {
    inner: perfy::ui::source::trace::TraceSource,
    status: Arc<Mutex<StatusReply>>,
}

impl DataSource for Switchable {
    fn describe(&self) -> String {
        self.inner.describe()
    }
    fn connect(&mut self) -> Result<perfy_wire::ui::HelloAck, perfy::ui::source::SourceError> {
        self.inner.connect()
    }
    fn disconnect(&mut self) {
        self.inner.disconnect();
    }
    fn status(&mut self) -> Result<StatusReply, perfy::ui::source::SourceError> {
        self.inner.status()?;
        Ok(self.status.lock().expect("status").clone())
    }
    fn diagnostics(
        &mut self,
    ) -> Result<perfy_wire::ui::DiagnosticsReply, perfy::ui::source::SourceError> {
        self.inner.diagnostics()
    }
    fn catalog(
        &mut self,
        epoch: u64,
    ) -> Result<perfy_wire::ui::CatalogReply, perfy::ui::source::SourceError> {
        self.inner.catalog(epoch)
    }
    fn inventory(
        &mut self,
    ) -> Result<Option<perfy_wire::ui::InventorySnapshot>, perfy::ui::source::SourceError> {
        self.inner.inventory()
    }
    fn query_series(
        &mut self,
        query: &perfy_wire::ui::SeriesQuery,
    ) -> Result<perfy_wire::ui::SeriesData, perfy::ui::source::SourceError> {
        self.inner.query_series(query)
    }
    fn subscribe(
        &mut self,
        selection: perfy_wire::ui::SeriesSelection,
    ) -> Result<u64, perfy::ui::source::SourceError> {
        self.inner.subscribe(selection)
    }
    fn next_push(
        &mut self,
        timeout: std::time::Duration,
    ) -> Result<Option<(u64, perfy_wire::ui::Push)>, perfy::ui::source::SourceError> {
        self.inner.next_push(timeout)
    }
    fn top_processes(
        &mut self,
    ) -> Result<Option<perfy::ui::source::TopProcesses>, perfy::ui::source::SourceError> {
        self.inner.top_processes()
    }
    fn advice(
        &mut self,
        at: Option<perfy_model::time::Timestamp>,
    ) -> Result<perfy_wire::advice::AdviceReply, perfy::ui::source::SourceError> {
        self.inner.advice(at)
    }
    fn compare(
        &mut self,
        request: &perfy_wire::advice::CompareRequest,
    ) -> Result<perfy_wire::advice::CompareReply, perfy::ui::source::SourceError> {
        self.inner.compare(request)
    }
}

/// A window over a source whose first status says `no_agent`, on `endpoint`, with `local`. Returns the window, the
/// shared status, the clock and the counter of agent starts.
struct Window {
    h: Harness<'static, App>,
    status: Arc<Mutex<StatusReply>>,
    clock: Arc<ManualClock>,
    starts: Arc<AtomicUsize>,
}

fn window(look: Look, no_agent: bool, endpoint: Option<Endpoint>, local: FixedLocal) -> Window {
    let shared = Arc::new(Mutex::new(status(no_agent)));
    let source = Switchable {
        inner: trace_source(),
        status: shared.clone(),
    };
    let clock = Arc::new(ManualClock::new(last_tick(&trace())));
    let starts = local.starts();
    let app = App::new(AppConfig {
        feed: Box::new(InlineFeed::with_clock(source, clock.clone())),
        clock: clock.clone(),
        zone: zone(),
        prefs_store: None,
        prefs: perfy::ui::prefs::Prefs {
            theme: look.theme,
            number_style: look.numbers,
        },
        local: Box::new(local),
        endpoint,
        reconnector: None,
    });
    let mut h = harness(app);
    h.run();
    Window {
        h,
        status: shared,
        clock,
        starts,
    }
}

fn console() -> Endpoint {
    Endpoint::console("perfy-test-6a1f0c3e-5b2d-4e7a-9c11-0d8f3a2b7e45")
        .expect("a console pipe name")
}

#[test]
fn a_window_without_an_agent_starts_it_once_by_itself() {
    for look in [DARK, LIGHT] {
        let mut w = window(look, true, Some(Endpoint::service()), FixedLocal::default());
        assert_eq!(w.starts.load(Ordering::SeqCst), 1);
        let note = w.h.state().agent_note().expect("a note").to_owned();
        assert!(note.starts_with(AUTOSTARTED), "{note}");
        // Later statuses that still list no agent start nothing more.
        for _ in 0..3 {
            w.clock.advance_micros(5_000_000);
            w.h.run();
        }
        assert_eq!(w.starts.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn an_agent_turned_off_at_sign_in_is_not_started() {
    let mut local = FixedLocal::default();
    local.sign_in = false;
    let w = window(DARK, true, Some(Endpoint::service()), local);
    assert_eq!(w.starts.load(Ordering::SeqCst), 0);
    assert_eq!(w.h.state().agent_note(), None);
}

/// Item 565 (BC-3513): the collector counts only the agent of the console session, so a window in another session
/// (Remote Desktop) starts none by itself.
#[test]
fn a_window_in_another_session_starts_no_agent_by_itself() {
    let local = FixedLocal::default().in_session(perfy::ui::agent_session::AgentSession::Other);
    let w = window(DARK, true, Some(Endpoint::service()), local);
    assert_eq!(w.starts.load(Ordering::SeqCst), 0);
    assert_eq!(w.h.state().agent_note(), None);
}

#[test]
fn a_running_agent_is_not_started_again() {
    let w = window(
        DARK,
        false,
        Some(Endpoint::service()),
        FixedLocal::default(),
    );
    assert_eq!(w.starts.load(Ordering::SeqCst), 0);
}

/// The user quits the agent while the window is open: the window does not start it again.
#[test]
fn an_agent_that_ends_while_the_window_is_open_is_not_started_again() {
    let mut w = window(
        DARK,
        false,
        Some(Endpoint::service()),
        FixedLocal::default(),
    );
    *w.status.lock().expect("status") = status(true);
    for _ in 0..3 {
        w.clock.advance_micros(5_000_000);
        w.h.run();
    }
    assert!(
        w.h.state()
            .model
            .status
            .as_ref()
            .is_some_and(|s| s.no_agent_in_session),
        "the window saw the agent end"
    );
    assert_eq!(w.starts.load(Ordering::SeqCst), 0);
}

#[test]
fn a_console_host_or_the_trace_window_starts_nothing() {
    for endpoint in [Some(console()), None] {
        let w = window(DARK, true, endpoint, FixedLocal::default());
        assert_eq!(w.starts.load(Ordering::SeqCst), 0);
    }
}

/// Item 623 (A-05, R-B-12, A-12, R-B-13; BC-3793): a console host counts only an agent started with its pipe, and the
/// Start buttons start the installed agent, which serves the installed service. So a console host's window offers no
/// Start button, gives the command instead, says that no agent is connected to this console host, and names the
/// console host, not the service, with the check that its pipe got. In both themes.
#[test]
fn a_console_host_s_window_gives_the_agent_command_and_names_the_console_host_in_both_themes() {
    use perfy::ui::agent_session::{CONSOLE_HOST_NO_AGENT_BANNER, CONSOLE_HOST_START};
    for look in [DARK, LIGHT] {
        let mut w = window(look, true, Some(console()), FixedLocal::default());
        assert_eq!(value_of(&w.h, "No agent"), CONSOLE_HOST_NO_AGENT_BANNER);
        assert!(w.h.query_by_label(START).is_none(), "no Start on Now");
        let connection = value_of(&w.h, "Connection");
        assert!(
            connection.starts_with("Console host running (")
                && connection.contains("console host build")
                && connection
                    .contains("the pipe's owner (the current user) was checked before connecting")
                && !connection.contains("service's process"),
            "{connection}"
        );
        open(&mut w.h, "About");
        assert!(w.h.query_by_label(START).is_none(), "no Start on About");
        assert_eq!(value_of(&w.h, "Agent start"), CONSOLE_HOST_START);
        assert!(
            value_of(&w.h, "Service version").starts_with("Console host, build "),
            "{}",
            value_of(&w.h, "Service version")
        );
        assert_eq!(w.starts.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn a_failed_own_start_says_so() {
    let mut local = FixedLocal::default();
    local.start = Err("Access is denied. (os error 5)".to_owned());
    let w = window(DARK, true, Some(Endpoint::service()), local);
    assert_eq!(w.starts.load(Ordering::SeqCst), 1);
    assert_eq!(
        w.h.state().agent_note(),
        Some(
            format!("{AUTOSTART_FAILED} The agent did not start: Access is denied. (os error 5)")
                .as_str()
        )
    );
}

/// T4-UI: on the built-in Administrator account without a split token (every program runs elevated) the window's
/// own start is refused with what is true there; the Now banner read "...: This window runs as administrator ...:
/// open Perfy from a standard window to start it", and that account has no standard window. The offer comes from
/// the window's token through `agent_offer_for`, the refusal is the one `SystemLocal::start_agent` returns, and the
/// banner is read through AccessKit, in both themes.
#[test]
fn the_built_in_administrator_is_told_to_sign_in_with_a_standard_account() {
    let token = perfy_win::process::TokenDump {
        user: "S-1-5-21-1004336348-1177238915-682003330-500".to_owned(),
        groups: Vec::new(),
        privileges: Vec::new(),
        elevated: true,
        elevation_type: 1,
        integrity: None,
        session_id: 2,
    };
    let offer = perfy::ui::local::agent_offer_for(Ok(&token), || true);
    let refusal = offer.refusal().expect("a refusal");
    for look in [DARK, LIGHT] {
        let mut local = FixedLocal::default();
        local.facts.agent = offer.clone();
        local.start = Err(refusal.clone());
        let w = window(look, true, Some(Endpoint::service()), local);
        assert_eq!(
            value_of(&w.h, "Agent start result"),
            format!(
                "{AUTOSTART_FAILED} The agent did not start: this account (the built-in Administrator) runs every \
                 program as administrator, and the agent never runs elevated: sign in with a standard account to \
                 start it"
            )
        );
    }
}

/// Review of item 565 (BC-3513): a Remote Desktop connection can take the console session over while the window and
/// its pipe stay as they are, and a reconnection at the computer's own screen moves it back. The window asks its
/// session again with each status reply, so the banner of Now changes its words and its Start button at the next
/// status, both ways (the trace window, which starts nothing by itself).
#[test]
fn a_session_switch_that_keeps_the_pipe_changes_the_banner_at_the_next_status() {
    let local = FixedLocal::default();
    let session = local.session();
    let mut w = window(DARK, true, None, local);
    assert_eq!(value_of(&w.h, "No agent"), perfy::ui::pages::now::NO_AGENT);
    assert!(w.h.query_by_label(START).is_some());
    *session.lock().expect("session") = AgentSession::Other;
    w.clock.advance_micros(6_000_000);
    w.h.run();
    assert_eq!(
        value_of(&w.h, "No agent"),
        AgentSession::Other.no_agent_banner()
    );
    assert!(w.h.query_by_label(START).is_none());
    *session.lock().expect("session") = AgentSession::Console;
    w.clock.advance_micros(6_000_000);
    w.h.run();
    assert_eq!(value_of(&w.h, "No agent"), perfy::ui::pages::now::NO_AGENT);
    assert!(w.h.query_by_label(START).is_some());
}

/// Review of item 565 (BC-3515): a click on Start after the session switched, before the next status shows it, asks
/// the session again and starts nothing; the note says why.
#[test]
fn a_start_after_a_session_switch_not_yet_shown_starts_nothing() {
    let local = FixedLocal::default();
    let session = local.session();
    let mut w = window(DARK, true, None, local);
    *session.lock().expect("session") = AgentSession::Other;
    w.h.get_by_label(START).click();
    w.h.run();
    assert_eq!(w.starts.load(Ordering::SeqCst), 0);
    assert_eq!(
        w.h.state().agent_note(),
        Some(
            format!(
                "The agent did not start: {}",
                AgentSession::Other.start_refusal().expect("a refusal")
            )
            .as_str()
        )
    );
}

/// Review of item 565: a window opened in another session starts no agent, and starts it once by itself at the
/// first status it gets in the console session (the user came back to the computer's own screen; a session switch
/// can also leave no console session for a moment, which must not cancel the start for good).
#[test]
fn a_window_that_reaches_the_console_session_starts_the_agent_once() {
    let local = FixedLocal::default().in_session(AgentSession::Other);
    let session = local.session();
    let mut w = window(DARK, true, Some(Endpoint::service()), local);
    assert_eq!(w.starts.load(Ordering::SeqCst), 0);
    *session.lock().expect("session") = AgentSession::Console;
    for _ in 0..3 {
        w.clock.advance_micros(5_000_000);
        w.h.run();
    }
    assert_eq!(w.starts.load(Ordering::SeqCst), 1);
}
