//! Whether this window's session is the session whose agent the collector counts (item 565, BC-3513): the collector
//! counts only the agent of the active console session (`perfy-collector` `agent_hub.rs`, the session shown on the
//! computer's own screen), so for a window in a Remote Desktop session, a signed-in user that was switched out, or a
//! computer without a console session, "no agent in this session" is not what the status says, and an agent started
//! from that window would not be counted.
//!
//! [`AgentSession::of`] decides from the session pair (this window's, the console's), which the caller reads; the
//! window reads them at start, at each connection, at each status reply (every 5 s while connected) and just before
//! each start of the agent ([`crate::ui::local::Local::agent_session`]), never per frame, so that a session switch
//! that keeps the pipe connected (a Remote Desktop connection that takes the console session over) is seen within a
//! status. The texts of the second case are here, once.
//!
//! Their step: the installer's Run value (HKLM) starts the agent at each sign-in, so signing in at the computer's own
//! screen starts the counted agent; someone already signed in there, or an agent turned off in Windows' Startup
//! apps, needs the Start button of About in that session.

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
    /// A console host's window (debug builds only; item 623, A-05, R-B-12): the console host counts only an agent
    /// started with its pipe (`perfy-agent --supervise --pipe <pipe>`), and the Start buttons start the installed
    /// agent, which serves the installed service: no button, and the command instead.
    ConsoleHost,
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
            AgentSession::ConsoleHost => CONSOLE_HOST_NO_AGENT_SENTENCE,
        }
    }

    /// The phrase for `NoAgentInSession` after "<source>: ".
    pub fn no_agent_short(self) -> &'static str {
        match self {
            AgentSession::Console => "the Perfy agent is not running in this session",
            AgentSession::Other => OTHER_NO_AGENT_SHORT,
            AgentSession::ConsoleHost => CONSOLE_HOST_NO_AGENT_SHORT,
        }
    }

    /// The line of the banner of Now and of About's Agent card that says no agent runs.
    pub fn no_agent_banner(self) -> &'static str {
        match self {
            AgentSession::Console => crate::ui::pages::now::NO_AGENT,
            AgentSession::Other => OTHER_NO_AGENT_BANNER,
            AgentSession::ConsoleHost => CONSOLE_HOST_NO_AGENT_BANNER,
        }
    }

    /// The line of About's Agent card while the collector lists an agent.
    pub fn agent_serves(self) -> &'static str {
        match self {
            AgentSession::Console => {
                "An agent serves this session (GPU power, clocks and fan, cooler, Game Mode and the foreground \
                 application)"
            }
            AgentSession::Other => OTHER_AGENT_SERVES,
            AgentSession::ConsoleHost => CONSOLE_HOST_AGENT_SERVES,
        }
    }

    /// Why this window offers no Start button, as the value of About's "Agent start" line; `None` where the button
    /// is offered.
    pub fn start_refusal(self) -> Option<&'static str> {
        match self {
            AgentSession::Console => None,
            AgentSession::Other => Some(OTHER_START_REFUSAL),
            AgentSession::ConsoleHost => Some(CONSOLE_HOST_START),
        }
    }

    /// A source's status as a line of a report writes it ("unavailable: <reason> (<detail>)", as `SourceStatus`'s
    /// `Display`), with the reason `NoAgentInSession` worded for this session ([`AgentSession::no_agent_short`]); the
    /// console session gives `Display`'s text byte for byte (item 576).
    pub fn status_text(self, status: &perfy_model::status::SourceStatus) -> String {
        use perfy_model::status::{ReasonCode, SourceStatus};
        let (word, reason, detail) = match status {
            SourceStatus::Degraded { reason, detail } => ("degraded", reason, detail.as_str()),
            SourceStatus::Unavailable { reason, detail } => {
                ("unavailable", reason, detail.as_str())
            }
            SourceStatus::Disabled { reason } => ("disabled", reason, ""),
            SourceStatus::Ok => return status.to_string(),
        };
        if *reason != ReasonCode::NoAgentInSession {
            return status.to_string();
        }
        let short = self.no_agent_short();
        if detail.is_empty() {
            format!("{word}: {short}")
        } else {
            format!("{word}: {short} ({detail})")
        }
    }
}

/// Explain's words for the cause (`perfy_analyze::explain`, item 546), then what this session adds and the step.
pub const OTHER_NO_AGENT_SENTENCE: &str = "No Perfy agent is running in the session shown on the computer's own \
     screen, and an agent started from this session is not counted. To have it read, sign in at the computer's own \
     screen: the agent will start with the sign-in. If someone is already signed in there, or the agent is turned \
     off in Windows' Startup apps, open Perfy in that session and click Start Perfy agent on About.";
/// After "<source>: ".
pub const OTHER_NO_AGENT_SHORT: &str =
    "no Perfy agent is running in the session shown on the computer's own screen";
/// The banner of Now.
pub const OTHER_NO_AGENT_BANNER: &str = "No Perfy agent in the session shown on the computer's own screen: the GPU's \
     power, clocks and fan, the cooler, the foreground application, Game Mode and BitLocker are not read. Sign in \
     at the computer's own screen to have them read: the agent will start with the sign-in, unless it is turned \
     off in Windows' Startup apps.";
/// The Agent card while an agent is listed.
pub const OTHER_AGENT_SERVES: &str = "An agent serves the session shown on the computer's own screen (GPU power, \
     clocks and fan, cooler, Game Mode and the foreground application)";
/// The value of "Agent start".
pub const OTHER_START_REFUSAL: &str = "Perfy counts only the agent of the session shown on the computer's own \
     screen, so an agent started from this session would not be counted: sign in at the computer's own screen, \
     where the agent will start with the sign-in, or open Perfy in that session and click Start Perfy agent on \
     About";

/// The value of "Agent start" on a console host: why there is no Start button (the banner above it gives the command).
pub const CONSOLE_HOST_START: &str = "Perfy's Start buttons start the installed agent, which serves the installed \
     service, not this console host";
/// The sentence of a source that needs the agent, on a console host.
pub const CONSOLE_HOST_NO_AGENT_SENTENCE: &str =
    "No Perfy agent is connected to this console host.";
/// After "<source>: ".
pub const CONSOLE_HOST_NO_AGENT_SHORT: &str = "no Perfy agent is connected to this console host";
/// The banner of Now on a console host.
pub const CONSOLE_HOST_NO_AGENT_BANNER: &str = "No Perfy agent is connected to this console host: the GPU's power, \
     clocks and fan, the cooler, the foreground application, Game Mode and BitLocker are not read. To start one, run \
     perfy-agent --supervise --pipe followed by the console host's pipe (About, Connection, Pipe) in a terminal, \
     from the folder of this build; the console host will list the agent once it connects.";
/// The Agent card while the console host lists an agent.
pub const CONSOLE_HOST_AGENT_SERVES: &str = "An agent serves this console host (GPU power, clocks and fan, cooler, \
     Game Mode and the foreground application)";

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

    /// Item 623 (A-04, R-B-14): without the agent, Windows still gives the GPU's load, temperature and VRAM, so the
    /// texts of both sessions name what only the agent reads, never "the GPU sensors" as a whole.
    #[test]
    fn the_agent_texts_name_only_what_the_agent_reads_of_the_gpu() {
        for s in [AgentSession::Console, AgentSession::Other] {
            for text in [s.no_agent_banner(), s.agent_serves()] {
                assert!(
                    !text.contains("GPU sensors") && text.contains("power, clocks and fan"),
                    "{text}"
                );
            }
        }
    }

    /// Item 623 (A-05, R-B-12): a console host's window offers no Start button (it would start the installed
    /// service's agent), names the console host in every sentence, and gives the command with the console host's
    /// pipe in its banner.
    #[test]
    fn a_console_host_s_texts_name_it_and_give_the_command() {
        let s = AgentSession::ConsoleHost;
        assert!(!s.counts_agent_started_here());
        assert!(s.start_refusal().is_some());
        for text in [
            s.no_agent_sentence(),
            s.no_agent_short(),
            s.no_agent_banner(),
        ] {
            assert!(text.contains("console host"), "{text}");
            assert!(!text.contains("in this session"), "{text}");
        }
        assert!(
            s.no_agent_banner()
                .contains("perfy-agent --supervise --pipe followed by the console host's pipe"),
            "{}",
            s.no_agent_banner()
        );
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

    /// Review of item 565: the step of the other session is the sign-in at the computer's own screen, where the
    /// installer's Run value starts the agent, with the Start button there when that does not start it.
    #[test]
    fn the_texts_of_the_other_session_give_the_sign_in_at_the_computer_s_screen() {
        let s = AgentSession::Other;
        let refusal = s.start_refusal().unwrap_or_default();
        for text in [s.no_agent_sentence(), s.no_agent_banner(), refusal] {
            assert!(
                text.to_lowercase()
                    .contains("sign in at the computer's own screen")
                    && text.contains("the agent will start with the sign-in"),
                "{text}"
            );
            assert!(!text.contains("To start one, open Perfy in that session"));
        }
        for text in [s.no_agent_sentence(), refusal] {
            assert!(
                text.contains("open Perfy in that session and click Start Perfy agent"),
                "{text}"
            );
        }
    }

    /// Item 576: the console session's status line is `Display`'s, byte for byte, for every status; another session
    /// words `NoAgentInSession` alone, keeping the detail.
    #[test]
    fn the_status_line_of_a_report_is_worded_for_the_session() {
        use perfy_model::status::{ReasonCode, SourceStatus};
        let mut all = vec![SourceStatus::Ok];
        for &reason in ReasonCode::all() {
            all.push(SourceStatus::Disabled { reason });
            for detail in ["", "adlx: x"] {
                all.push(SourceStatus::Degraded {
                    reason,
                    detail: detail.to_owned(),
                });
                all.push(SourceStatus::Unavailable {
                    reason,
                    detail: detail.to_owned(),
                });
            }
        }
        for status in &all {
            assert_eq!(
                AgentSession::Console.status_text(status),
                status.to_string()
            );
            let other = AgentSession::Other.status_text(status);
            match status {
                SourceStatus::Unavailable { reason, .. }
                | SourceStatus::Degraded { reason, .. }
                | SourceStatus::Disabled { reason }
                    if *reason == ReasonCode::NoAgentInSession =>
                {
                    assert!(other.contains(OTHER_NO_AGENT_SHORT), "{other}");
                }
                _ => assert_eq!(other, status.to_string()),
            }
        }
        let with_detail = SourceStatus::Unavailable {
            reason: ReasonCode::NoAgentInSession,
            detail: "d".to_owned(),
        };
        assert_eq!(
            AgentSession::Other.status_text(&with_detail),
            format!("unavailable: {OTHER_NO_AGENT_SHORT} (d)")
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
