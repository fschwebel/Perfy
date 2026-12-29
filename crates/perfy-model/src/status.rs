//! Source status and stable reason codes.
//!
//! Every provider reports a status instead of failing. Reason codes are stored and sent on the wire, so
//! their numeric values are append-only: never renumber or reuse a code.

use std::fmt;

/// Why a source is degraded, unavailable or disabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum ReasonCode {
    NotPresent = 1,
    NotSupported = 2,
    NeedsElevation = 3,
    NeedsUserSession = 4,
    NoUserLoggedOn = 5,
    NoAgentInSession = 6,
    VendorRuntimeMissing = 7,
    VersionNotAllowListed = 8,
    SignatureInvalid = 9,
    HashNotAllowListed = 10,
    UnsafeDirectoryAcl = 11,
    DriverNotRunning = 12,
    UnexpectedSideEffect = 13,
    BrokerNotRunning = 14,
    DisabledByConfig = 15,
    BuiltWithoutFeature = 16,
    OsBuildNotAllowed = 17,
    Hung = 18,
    Panicked = 19,
    CrashLoop = 20,
    Contended = 21,
    Transient = 22,
    ExposedToNonAdmins = 23,
    /// A part of the collector host (its runtime or its store) failed repeatedly; the host runs without it and
    /// retries it at a slow rate (D30, DEC-136; `perfy-collector` `exits`).
    PartRestarting = 24,
    /// The broker's safety stop of a vendor source (as `UnexpectedSideEffect`) whose mark it could not write
    /// (`RmsdkDisabled`, `PawnioDisabled`): the stop is held in the broker's memory and the mark written again at
    /// every recheck; the stop ends with the broker process if the mark is never written (OFF-EDGE, #120,
    /// DEC-173). The collector reports it for the broker's `perfy_wire::broker::CODE_MARK_NOT_WRITTEN`.
    StopNotRecorded = 25,
    /// The user stopped recording in Settings (#88, DEC-184): the collector holds its sources, the broker idles its
    /// helpers and the agent exits until recording is turned on again. Only the collector derives it.
    RecordingStopped = 26,
}

const ALL_REASONS: [ReasonCode; 26] = [
    ReasonCode::NotPresent,
    ReasonCode::NotSupported,
    ReasonCode::NeedsElevation,
    ReasonCode::NeedsUserSession,
    ReasonCode::NoUserLoggedOn,
    ReasonCode::NoAgentInSession,
    ReasonCode::VendorRuntimeMissing,
    ReasonCode::VersionNotAllowListed,
    ReasonCode::SignatureInvalid,
    ReasonCode::HashNotAllowListed,
    ReasonCode::UnsafeDirectoryAcl,
    ReasonCode::DriverNotRunning,
    ReasonCode::UnexpectedSideEffect,
    ReasonCode::BrokerNotRunning,
    ReasonCode::DisabledByConfig,
    ReasonCode::BuiltWithoutFeature,
    ReasonCode::OsBuildNotAllowed,
    ReasonCode::Hung,
    ReasonCode::Panicked,
    ReasonCode::CrashLoop,
    ReasonCode::Contended,
    ReasonCode::Transient,
    ReasonCode::ExposedToNonAdmins,
    ReasonCode::PartRestarting,
    ReasonCode::StopNotRecorded,
    ReasonCode::RecordingStopped,
];

impl ReasonCode {
    pub const fn code(self) -> u16 {
        self as u16
    }

    pub fn from_code(code: u16) -> Option<ReasonCode> {
        ALL_REASONS.iter().copied().find(|r| r.code() == code)
    }

    pub fn all() -> &'static [ReasonCode] {
        &ALL_REASONS
    }

    /// The reason as the collector takes it from a peer (the broker, a helper through it, an agent): a reason only
    /// the collector derives becomes `Transient`. These are `StopNotRecorded` (from the broker's code, DEC-173),
    /// `RecordingStopped` (#88), `BrokerNotRunning` (the collector's own link to the broker, and its own failed query
    /// of the service manager, item 619), `NoAgentInSession` (the collector's own count of the agents of the console
    /// session) and `PartRestarting` (a part of the collector host that failed and that the host tries again, D30,
    /// R28-F02). No peer can then make the window say that a safety stop is not recorded, that recording is stopped,
    /// that the service could not query Windows, that no agent runs in the session, or that Perfy will try a part
    /// again within the hour (security review of #120, L-1; item 648). Every other reason is kept.
    pub const fn received(self) -> ReasonCode {
        match self {
            ReasonCode::StopNotRecorded
            | ReasonCode::RecordingStopped
            | ReasonCode::BrokerNotRunning
            | ReasonCode::NoAgentInSession
            | ReasonCode::PartRestarting => ReasonCode::Transient,
            other => other,
        }
    }

    /// Short English explanation for the logs, `doctor` and the hardware report; the window has its own words
    /// (`perfy` `ui::source_names`, item 496).
    pub const fn describe(self) -> &'static str {
        match self {
            ReasonCode::NotPresent => "the device or data source is not present",
            ReasonCode::NotSupported => "the hardware or driver does not support this measurement",
            ReasonCode::NeedsElevation => "requires administrator rights (runs in the broker)",
            ReasonCode::NeedsUserSession => {
                "requires an interactive user session (runs in the agent)"
            }
            ReasonCode::NoUserLoggedOn => "no user is logged on",
            ReasonCode::NoAgentInSession => "the Perfy agent is not running in this session",
            ReasonCode::VendorRuntimeMissing => {
                "a Visual C++ runtime file it needs is missing from System32"
            }
            ReasonCode::VersionNotAllowListed => {
                "the vendor component version is not on the allow-list"
            }
            ReasonCode::SignatureInvalid => {
                "the vendor component signature is invalid or unexpected"
            }
            ReasonCode::HashNotAllowListed => "the vendor component hash is not on the allow-list",
            ReasonCode::UnsafeDirectoryAcl => {
                "its file or a folder above it is not admin-only, or a foreign module was loaded with it"
            }
            ReasonCode::DriverNotRunning => "the required driver is not running",
            ReasonCode::UnexpectedSideEffect => {
                "drivers or services changed while it started; turned off as a precaution"
            }
            ReasonCode::BrokerNotRunning => "the Perfy broker service is not running",
            ReasonCode::DisabledByConfig => "disabled in the configuration",
            ReasonCode::BuiltWithoutFeature => "this build does not include the feature",
            ReasonCode::OsBuildNotAllowed => "this Windows build is not on the allow-list",
            ReasonCode::Hung => "the source stopped responding",
            ReasonCode::Panicked => "the source failed unexpectedly",
            ReasonCode::CrashLoop => "the helper process keeps failing",
            ReasonCode::Contended => "another tool held the hardware bus",
            ReasonCode::Transient => "a temporary error occurred",
            ReasonCode::ExposedToNonAdmins => "the driver is accessible to non-administrators",
            ReasonCode::PartRestarting => {
                "a part of the collector keeps failing; it is retried when the oldest of its failures is an hour old"
            }
            ReasonCode::StopNotRecorded => {
                "drivers or services changed while it started; turned off as a precaution, not saved yet"
            }
            ReasonCode::RecordingStopped => "recording is stopped in Settings",
        }
    }
}

/// Status of one data source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceStatus {
    Ok,
    Degraded { reason: ReasonCode, detail: String },
    Unavailable { reason: ReasonCode, detail: String },
    Disabled { reason: ReasonCode },
}

impl SourceStatus {
    pub fn is_ok(&self) -> bool {
        matches!(self, SourceStatus::Ok)
    }

    pub fn reason(&self) -> Option<ReasonCode> {
        match self {
            SourceStatus::Ok => None,
            SourceStatus::Degraded { reason, .. }
            | SourceStatus::Unavailable { reason, .. }
            | SourceStatus::Disabled { reason } => Some(*reason),
        }
    }
}

impl fmt::Display for SourceStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SourceStatus::Ok => f.write_str("ok"),
            SourceStatus::Degraded { reason, detail } => {
                write!(f, "degraded: {}", reason.describe())?;
                if !detail.is_empty() {
                    write!(f, " ({detail})")?;
                }
                Ok(())
            }
            SourceStatus::Unavailable { reason, detail } => {
                write!(f, "unavailable: {}", reason.describe())?;
                if !detail.is_empty() {
                    write!(f, " ({detail})")?;
                }
                Ok(())
            }
            SourceStatus::Disabled { reason } => write!(f, "disabled: {}", reason.describe()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip_and_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for &r in ReasonCode::all() {
            assert!(seen.insert(r.code()), "duplicate code {}", r.code());
            assert_eq!(ReasonCode::from_code(r.code()), Some(r));
        }
        assert_eq!(ReasonCode::from_code(0), None);
    }

    #[test]
    fn code_table_is_append_only() {
        // Golden table: an existing line may never change; new codes are appended.
        let table: String = ReasonCode::all()
            .iter()
            .map(|r| format!("{} {:?}\n", r.code(), r))
            .collect();
        let golden =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/reason-codes.txt");
        perfy_testkit::golden::assert_text(&golden, &table);
    }

    /// L-1 (security review of #120, item 648): only the collector derives `StopNotRecorded`, `RecordingStopped`
    /// (#88), `BrokerNotRunning`, `NoAgentInSession` and `PartRestarting`; from a peer they are `Transient`, and
    /// every other reason is kept as received.
    #[test]
    fn a_received_reason_never_is_one_only_the_collector_derives() {
        for &r in ReasonCode::all() {
            let got = r.received();
            if matches!(
                r,
                ReasonCode::StopNotRecorded
                    | ReasonCode::RecordingStopped
                    | ReasonCode::BrokerNotRunning
                    | ReasonCode::NoAgentInSession
                    | ReasonCode::PartRestarting
            ) {
                assert_eq!(got, ReasonCode::Transient);
            } else {
                assert_eq!(got, r, "{r:?}");
            }
        }
    }

    #[test]
    fn display_explains_the_reason() {
        let s = SourceStatus::Unavailable {
            reason: ReasonCode::NeedsElevation,
            detail: String::new(),
        };
        assert_eq!(
            s.to_string(),
            "unavailable: requires administrator rights (runs in the broker)"
        );
        assert_eq!(s.reason(), Some(ReasonCode::NeedsElevation));
        assert!(SourceStatus::Ok.is_ok());
    }
}
