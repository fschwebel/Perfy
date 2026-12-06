//! The `agent` provider: the console session's values the agent reports (ipc.md §7, M4a), on `sys`, every second.
//!
//! - `session.interactive`: 1 when the session had input within the last 60 s, from the agent's `InputIdle`
//!   (the raw idle time is never stored); STALE when the last report is older than 10 s.
//! - `session.game_mode`: the user's Game Mode setting, 1 on, 0 off; STALE until the agent reported it.
//! - `session.game_listed` (X3D-PLACEMENT): whether Windows lists the foreground image as a game
//!   (`HKCU\System\GameConfigStore\Children`, read by the agent), 1 listed, 0 not listed; STALE when unknown or
//!   not reported for the current foreground.
//! - `session.display.refresh` (item 406): the refresh rate, Hz, Windows runs the display that shows the foreground
//!   window at (`ForegroundRefresh`); STALE (no value) before the agent's first report, when it reports no rate (no
//!   foreground window on a display, a failed read), after a rate the hub refused as implausible, and when its last
//!   report is older than `agent_hub::REFRESH_REPORT_MAX_AGE`. An agent that never sends it (one whose read always
//!   fails) leaves only this series without values.
//! - `session.display.index` (item 466): the display that shows the foreground window, as its index in the
//!   inventory's display list (`ForegroundDisplay`; 0 is `display.0`); STALE (no value) before the agent's first
//!   report, when it reports none (no foreground window on a display, a failed read, a virtual display, a cloned
//!   source) and when its last report is older than `agent_hub::REFRESH_REPORT_MAX_AGE`; an agent of protocol 6 never
//!   connects to this collector (ipc.md §2.3).
//!
//! Only the agent of the active console session counts ([`AgentHub`]). Without one the provider reports
//! `Absent{NoAgentInSession}`: the runtime writes SOURCE_ERROR samples, marks the source Unavailable with that
//! reason and keeps calling it, so the values come back as soon as an agent connects.

use crate::agent_hub::AgentHub;
use perfy_collect::provider::{Cadence, FrameWriter, Provider, ProviderError, TickCtx};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, SeriesDesc};
use perfy_model::status::ReasonCode;
use perfy_wire::agent::{GameListing, GameMode};
use std::sync::Arc;

/// The source name of the session series.
pub const SOURCE: &str = "agent";
/// The series, in `describe()` order (a new series is appended: the order is each value's index in the frame).
pub const SERIES: [&str; 5] = [
    "session.interactive",
    "session.game_mode",
    "session.game_listed",
    "session.display.refresh",
    "session.display.index",
];

/// The `agent` provider.
pub struct SessionProvider {
    hub: Arc<AgentHub>,
}

impl SessionProvider {
    pub fn new(hub: Arc<AgentHub>) -> SessionProvider {
        SessionProvider { hub }
    }
}

impl Provider for SessionProvider {
    fn source(&self) -> &str {
        SOURCE
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        SERIES
            .iter()
            .filter_map(|m| perfy_model::metrics::desc(m, EntityKey::system(), SOURCE).ok())
            .collect()
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn sample(&mut self, _ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        let Some(values) = self.hub.session_values() else {
            return Err(ProviderError::Absent {
                reason: ReasonCode::NoAgentInSession,
                detail: "no agent in the console session".to_owned(),
            });
        };
        match values.interactive {
            Some(on) => out.put(0, f64::from(u8::from(on))),
            None => out.invalid(0, SampleFlags::STALE),
        }
        match values.game_mode {
            Some(GameMode::On) => out.put(1, 1.0),
            Some(GameMode::Off) => out.put(1, 0.0),
            None => out.invalid(1, SampleFlags::STALE),
        }
        match values.game_listed {
            Some(GameListing::Yes) => out.put(2, 1.0),
            Some(GameListing::No) => out.put(2, 0.0),
            Some(GameListing::Unknown) | None => out.invalid(2, SampleFlags::STALE),
        }
        match values.refresh_hz {
            Some(hz) => out.put(3, hz),
            None => out.invalid(3, SampleFlags::STALE),
        }
        match values.display_index {
            Some(index) => out.put(4, f64::from(index)),
            None => out.invalid(4, SampleFlags::STALE),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_hub::{DEFAULT_CONFIGURE, Identity};
    use perfy_model::time::{QpcInstant, Timestamp};
    use perfy_wire::agent::AgentMessage;

    fn hub(console: Option<u32>) -> Arc<AgentHub> {
        Arc::new(AgentHub::with(
            DEFAULT_CONFIGURE,
            Box::new(move || console),
            Box::new(|| Some(Ok(Vec::new()))),
            Box::new(|| (1_000_000, 10_000_000)),
        ))
    }

    fn ctx() -> TickCtx {
        TickCtx {
            tick: Timestamp::from_secs(1),
            qpc: QpcInstant(1),
            qpc_frequency: 10_000_000,
        }
    }

    fn identity(session: u32) -> Identity {
        Identity {
            session,
            sid: "S-1-5-21-1-2-3-1001".to_owned(),
            pid: 4242,
        }
    }

    #[test]
    fn the_series_are_in_the_catalogue() {
        let p = SessionProvider::new(hub(Some(1)));
        assert_eq!(p.describe().len(), SERIES.len());
    }

    #[test]
    fn without_an_agent_in_the_console_session_the_source_is_absent() {
        let h = hub(Some(1));
        let mut p = SessionProvider::new(Arc::clone(&h));
        let mut out = FrameWriter::new();
        let absent = |r: Result<(), ProviderError>| {
            matches!(
                r,
                Err(ProviderError::Absent {
                    reason: ReasonCode::NoAgentInSession,
                    ..
                })
            )
        };
        assert!(absent(p.sample(&ctx(), &mut out)));
        // An agent of another session does not count.
        h.register(identity(2)).unwrap();
        assert!(absent(p.sample(&ctx(), &mut out)));
    }

    #[test]
    fn reported_values_are_written_and_missing_ones_are_stale() {
        let h = hub(Some(1));
        let id = h.register(identity(1)).unwrap();
        let mut p = SessionProvider::new(Arc::clone(&h));
        let mut out = FrameWriter::new();
        p.sample(&ctx(), &mut out).unwrap();
        assert_eq!(
            out.entries(),
            [
                (0, None, SampleFlags::STALE),
                (1, None, SampleFlags::STALE),
                (2, None, SampleFlags::STALE),
                (3, None, SampleFlags::STALE),
                (4, None, SampleFlags::STALE)
            ]
        );
        h.apply(id, AgentMessage::InputIdle { idle_ms: 1500 })
            .unwrap();
        h.apply(id, AgentMessage::GameMode(GameMode::Off)).unwrap();
        out.clear();
        p.sample(&ctx(), &mut out).unwrap();
        // Item 406: an agent that never reports the refresh rate (one whose read always fails) leaves only that
        // series without a value; item 466: the same for the display that shows the foreground window.
        assert_eq!(
            out.entries(),
            [
                (0, Some(1.0), SampleFlags::NONE),
                (1, Some(0.0), SampleFlags::NONE),
                (2, None, SampleFlags::STALE),
                (3, None, SampleFlags::STALE),
                (4, None, SampleFlags::STALE)
            ]
        );
        h.apply(id, AgentMessage::InputIdle { idle_ms: 120_000 })
            .unwrap();
        out.clear();
        p.sample(&ctx(), &mut out).unwrap();
        assert_eq!(out.entries()[0], (0, Some(0.0), SampleFlags::NONE));
    }

    /// X3D-PLACEMENT: the listing of the current foreground is written, an unknown one is STALE, and a new
    /// foreground drops the previous listing.
    #[test]
    fn the_game_listing_of_the_current_foreground_is_written() {
        use perfy_wire::agent::{ForegroundProcess, GameListed, ImageName};
        let h = hub(Some(1));
        let id = h.register(identity(1)).unwrap();
        let mut p = SessionProvider::new(Arc::clone(&h));
        let fg = |pid: u32| {
            AgentMessage::Foreground(Some(ForegroundProcess {
                pid,
                create_time: 77,
                image: ImageName::new("game.exe").unwrap(),
            }))
        };
        let listed = |pid: u32, listed: GameListing| {
            AgentMessage::GameListed(GameListed {
                pid,
                create_time: 77,
                listed,
            })
        };
        let third = |p: &mut SessionProvider| {
            let mut out = FrameWriter::new();
            p.sample(&ctx(), &mut out).unwrap();
            out.entries()[2]
        };
        h.apply(id, fg(10)).unwrap();
        h.apply(id, listed(10, GameListing::Yes)).unwrap();
        assert_eq!(third(&mut p), (2, Some(1.0), SampleFlags::NONE));
        h.apply(id, listed(10, GameListing::No)).unwrap();
        assert_eq!(third(&mut p), (2, Some(0.0), SampleFlags::NONE));
        h.apply(id, listed(10, GameListing::Unknown)).unwrap();
        assert_eq!(third(&mut p), (2, None, SampleFlags::STALE));
        h.apply(id, listed(10, GameListing::Yes)).unwrap();
        h.apply(id, fg(11)).unwrap();
        assert_eq!(
            third(&mut p),
            (2, None, SampleFlags::STALE),
            "a new foreground drops the listing"
        );
        h.apply(id, listed(10, GameListing::Yes)).unwrap();
        assert_eq!(
            third(&mut p),
            (2, None, SampleFlags::STALE),
            "a listing of another process is dropped"
        );
        assert_eq!(h.counters_of(id).unwrap().stale_listings, 1);
    }

    /// Item 406 (fault battery): a plausible refresh rate of the foreground's display is written; garbage (NaN,
    /// infinities, 0, negatives, below 1 Hz, above 10 000 Hz, huge) and a report of no rate leave the series without
    /// a value, and garbage is counted as rejected; the other session values keep being written throughout.
    #[test]
    fn the_refresh_rate_is_written_only_when_plausible_and_the_other_values_go_on() {
        let h = hub(Some(1));
        let id = h.register(identity(1)).unwrap();
        let mut p = SessionProvider::new(Arc::clone(&h));
        h.apply(id, AgentMessage::GameMode(GameMode::On)).unwrap();
        let sample = |p: &mut SessionProvider| {
            let mut out = FrameWriter::new();
            p.sample(&ctx(), &mut out).unwrap();
            (out.entries()[1], out.entries()[3])
        };
        let mode_on = (1, Some(1.0), SampleFlags::NONE);
        let no_rate = (3, None, SampleFlags::STALE);
        assert_eq!(
            sample(&mut p),
            (mode_on, no_rate),
            "before the first report"
        );
        let report = |hz| h.apply(id, AgentMessage::ForegroundRefresh(hz)).unwrap();
        report(Some(143.856));
        assert_eq!(
            sample(&mut p),
            (mode_on, (3, Some(143.856), SampleFlags::NONE))
        );
        let garbage = [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            0.0,
            -0.0,
            -60.0,
            0.5,
            10_000.5,
            4_294_967_295.0,
            f64::MAX,
        ];
        for hz in garbage {
            report(Some(60.0));
            report(Some(hz));
            assert_eq!(sample(&mut p), (mode_on, no_rate), "{hz}");
        }
        assert_eq!(
            h.counters_of(id).unwrap().rejected,
            garbage.len() as u64,
            "each implausible rate is counted"
        );
        report(Some(60.0));
        report(None);
        assert_eq!(sample(&mut p), (mode_on, no_rate), "no rate now");
        assert_eq!(
            h.counters_of(id).unwrap().rejected,
            garbage.len() as u64,
            "no rate is no rejection"
        );
        report(Some(59.94));
        assert_eq!(
            sample(&mut p),
            (mode_on, (3, Some(59.94), SampleFlags::NONE))
        );
    }

    /// Item 466 (fault battery): the display that shows the foreground window is written as its index; a report of
    /// none leaves the series without a value and the refresh rate, which comes in its own message, keeps being
    /// written, as do the other session values.
    #[test]
    fn the_foreground_display_is_written_as_its_index_and_the_rate_goes_on() {
        let h = hub(Some(1));
        let id = h.register(identity(1)).unwrap();
        let mut p = SessionProvider::new(Arc::clone(&h));
        h.apply(id, AgentMessage::GameMode(GameMode::On)).unwrap();
        let sample = |p: &mut SessionProvider| {
            let mut out = FrameWriter::new();
            p.sample(&ctx(), &mut out).unwrap();
            (out.entries()[1], out.entries()[3], out.entries()[4])
        };
        let mode_on = (1, Some(1.0), SampleFlags::NONE);
        let no_rate = (3, None, SampleFlags::STALE);
        let no_display = (4, None, SampleFlags::STALE);
        assert_eq!(sample(&mut p), (mode_on, no_rate, no_display));
        let shown = |index| h.apply(id, AgentMessage::ForegroundDisplay(index)).unwrap();
        shown(Some(1));
        assert_eq!(
            sample(&mut p),
            (mode_on, no_rate, (4, Some(1.0), SampleFlags::NONE)),
            "an index without a rate"
        );
        h.apply(id, AgentMessage::ForegroundRefresh(Some(60.0)))
            .unwrap();
        shown(None);
        assert_eq!(
            sample(&mut p),
            (mode_on, (3, Some(60.0), SampleFlags::NONE), no_display),
            "a rate without an index"
        );
        shown(Some(0));
        assert_eq!(
            sample(&mut p),
            (
                mode_on,
                (3, Some(60.0), SampleFlags::NONE),
                (4, Some(0.0), SampleFlags::NONE)
            )
        );
        assert_eq!(h.counters_of(id).unwrap().rejected, 0);
    }
}
