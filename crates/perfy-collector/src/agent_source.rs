//! The `agent` provider: the console session's values the agent reports (ipc.md §7, M4a), on `sys`, every second.
//!
//! - `session.interactive`: 1 when the session had input within the last 60 s, from the agent's `InputIdle`
//!   (the raw idle time is never stored); STALE when the last report is older than 10 s.
//! - `session.game_mode`: the user's Game Mode setting, 1 on, 0 off; STALE until the agent reported it.
//! - `session.game_listed` (X3D-PLACEMENT): whether Windows lists the foreground image as a game
//!   (`HKCU\System\GameConfigStore\Children`, read by the agent), 1 listed, 0 not listed; STALE when unknown or
//!   not reported for the current foreground.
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
/// The series, in `describe()` order.
pub const SERIES: [&str; 3] = [
    "session.interactive",
    "session.game_mode",
    "session.game_listed",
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
                (2, None, SampleFlags::STALE)
            ]
        );
        h.apply(id, AgentMessage::InputIdle { idle_ms: 1500 })
            .unwrap();
        h.apply(id, AgentMessage::GameMode(GameMode::Off)).unwrap();
        out.clear();
        p.sample(&ctx(), &mut out).unwrap();
        assert_eq!(
            out.entries(),
            [
                (0, Some(1.0), SampleFlags::NONE),
                (1, Some(0.0), SampleFlags::NONE),
                (2, None, SampleFlags::STALE)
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
}
