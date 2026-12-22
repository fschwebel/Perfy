//! Whether this window's session is the session whose agent the collector counts (item 565, BC-3513): the collector
//! counts only the agent of the active console session (`perfy-collector` `agent_hub.rs`, the session shown on the
//! computer's own screen), so for a window in a Remote Desktop session, a signed-in user that was switched out, or a
//! computer without a console session, "no agent in this session" is not what the status says, and an agent started
//! from that window would not be counted.
//!
//! [`AgentSession::of`] decides from the session pair (this window's, the console's), which the caller reads; the
//! window reads them once per connection and once per page open of About and Components
//! ([`crate::ui::local::Local::agent_session`]), never per frame. The texts of the second case are here, once.

/// Which session this window runs in, as far as the agent is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AgentSession {
    /// This window's session is the active console session, or the question could not be answered: today's words and
    /// the Start button.
    #[default]
    Console,
    /// Another session (Remote Desktop, a switched-out user), or no console session: the collector does not count an
    /// agent started here.
    Other,
}

impl AgentSession {
    /// The choice from the session of this window (`own`: the query's error text when it failed) and the active
    /// console session (`console`: `None` while no session is attached to the console). A failed query of this
    /// window's session keeps today's behaviour.
    pub fn of(own: Result<u32, String>, console: Option<u32>) -> AgentSession {
        match (own, console) {
            (Err(_), _) => AgentSession::Console,
            (Ok(own), Some(console)) if own == console => AgentSession::Console,
            (Ok(_), _) => AgentSession::Other,
        }
    }

    /// Whether the window may offer to start an agent: only the console session's agent is counted.
    pub fn counts_agent_started_here(self) -> bool {
        self == AgentSession::Console
    }

    /// The sentence of About, Sources for `NoAgentInSession`, and of the Hardware support card.
    pub fn no_agent_sentence(self) -> &'static str {
        match self {
            AgentSession::Console => "The Perfy agent is not running in this session.",
            AgentSession::Other => OTHER_NO_AGENT_SENTENCE,
        }
    }

    /// The phrase for `NoAgentInSession` after "<source>: ".
    pub fn no_agent_short(self) -> &'static str {
        match self {
            AgentSession::Console => "the Perfy agent is not running in this session",
            AgentSession::Other => OTHER_NO_AGENT_SHORT,
        }
    }

    /// The line of the banner of Now and of About's Agent card that says no agent runs.
    pub fn no_agent_banner(self) -> &'static str {
        match self {
            AgentSession::Console => crate::ui::pages::now::NO_AGENT,
            AgentSession::Other => OTHER_NO_AGENT_BANNER,
        }
    }

    /// The line of About's Agent card while the collector lists an agent.
    pub fn agent_serves(self) -> &'static str {
        match self {
            AgentSession::Console => {
                "An agent serves this session (GPU sensors, cooler, Game Mode and the foreground application)"
            }
            AgentSession::Other => OTHER_AGENT_SERVES,
        }
    }

    /// Why this window offers no Start button, as the value of About's "Agent start" line; `None` where the button
    /// is offered.
    pub fn start_refusal(self) -> Option<&'static str> {
        match self {
            AgentSession::Console => None,
            AgentSession::Other => Some(OTHER_START_REFUSAL),
        }
    }
}

/// Explain's words for the cause (`perfy_analyze::explain`, item 546), then what this session adds.
pub const OTHER_NO_AGENT_SENTENCE: &str = "No Perfy agent is running in the session shown on the computer's own \
     screen, and an agent started from this session is not counted. To start one, open Perfy in that session.";
/// After "<source>: ".
pub const OTHER_NO_AGENT_SHORT: &str =
    "no Perfy agent is running in the session shown on the computer's own screen";
/// The banner of Now.
pub const OTHER_NO_AGENT_BANNER: &str = "No Perfy agent in the session shown on the computer's own screen: the GPU \
     sensors, the cooler, the foreground application, Game Mode and BitLocker are not read.";
/// The Agent card while an agent is listed.
pub const OTHER_AGENT_SERVES: &str = "An agent serves the session shown on the computer's own screen (GPU sensors, \
     cooler, Game Mode and the foreground application)";
/// The value of "Agent start".
pub const OTHER_START_REFUSAL: &str = "Perfy counts only the agent of the session shown on the computer's own \
     screen, so an agent started from this session would not be counted: open Perfy in that session to start it";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_console_session_keeps_the_words_and_the_button() {
        let s = AgentSession::of(Ok(1), Some(1));
        assert_eq!(s, AgentSession::Console);
        assert!(s.counts_agent_started_here());
        assert_eq!(
            s.no_agent_sentence(),
            "The Perfy agent is not running in this session."
        );
        assert_eq!(s.start_refusal(), None);
    }

    #[test]
    fn another_session_gets_explains_words_and_no_button() {
        let s = AgentSession::of(Ok(3), Some(1));
        assert_eq!(s, AgentSession::Other);
        assert!(!s.counts_agent_started_here());
        assert!(s.no_agent_sentence().starts_with(
            "No Perfy agent is running in the session shown on the computer's own screen"
        ));
        assert!(s.no_agent_sentence().contains("not counted"));
        assert!(s.start_refusal().is_some());
    }

    #[test]
    fn no_console_session_is_another_session() {
        assert_eq!(AgentSession::of(Ok(3), None), AgentSession::Other);
    }

    #[test]
    fn a_failed_query_of_this_session_keeps_today_s_behaviour() {
        assert_eq!(
            AgentSession::of(Err("denied".to_owned()), Some(1)),
            AgentSession::Console
        );
        assert_eq!(
            AgentSession::of(Err("denied".to_owned()), None),
            AgentSession::Console
        );
    }

    #[test]
    fn no_text_of_the_other_session_says_this_session_has_the_agent_missing() {
        let s = AgentSession::Other;
        for text in [
            s.no_agent_sentence(),
            s.no_agent_short(),
            s.no_agent_banner(),
        ] {
            assert!(
                text.contains("computer's own screen"),
                "{text} does not name the session"
            );
            assert!(!text.contains("not running in this session"));
        }
    }
}
