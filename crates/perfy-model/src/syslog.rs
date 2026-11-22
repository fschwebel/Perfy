//! The Windows System-log events Perfy reads (G-01, REL-F10; docs/design/sensors.md section 20): seven events, each
//! identified by its provider (the `Provider Name` of the event's System properties) and its event ID only. The
//! collector stores them by their [`SystemEvent::code`] in the `system_event` table (docs/dev/storage-format.md
//! section 3); the codes are append-only (storage-format.md section 10, rule 2).
//!
//! Providers and IDs, with the message Windows gives each event (sources read 2026-11-22):
//! - `Microsoft-Windows-WHEA-Logger` 18 "A fatal hardware error has occurred.", 19 "A corrected hardware error has
//!   occurred." (both "Reported by component: Processor Core") and 47 "A corrected hardware error has occurred."
//!   ("Component: Memory"): the WHEA-Logger event manifest of Windows 11 (`wevtutil gp Microsoft-Windows-WHEA-Logger
//!   /ge /gm`, build 26300); the provider name: Microsoft Learn, "Querying the System Event Log for Hardware Error
//!   Events", 2024-12-17.
//! - `Microsoft-Windows-Kernel-Power` 41 "The system has rebooted without cleanly shutting down first.": Microsoft
//!   Learn, "Event ID 41 The system has rebooted without cleanly shutting down first", 2026-02-12.
//! - BugCheck 1001 "The computer has rebooted from a bugcheck.": Microsoft Learn, "Troubleshoot stop errors: Best
//!   practices and dump configuration recommendations", 2026-02-12 ("event ID 1001, Level: Error, and Source:
//!   BugCheck"). Windows 11 writes it under the provider name `Microsoft-Windows-WER-SystemErrorReporting`, whose
//!   display name is "BugCheck" (the publisher `BugCheck` has the same GUID, abce23e7-de45-4366-8631-84fa6c525952;
//!   `wevtutil gp`, measured on the development PC, 2026-11-22: a filter on the name `BugCheck` found none of its
//!   1001 events), so both names are matched.
//! - `Display` 4101 "Display driver %1 stopped responding and has successfully recovered.": Microsoft Learn
//!   (archived TechNet), "Event ID 4101 — Display Driver Timeout Detection and Recovery", updated 2007-12-11 (the
//!   classic source `Display` is still registered on Windows 11, `wevtutil gp Display`).
//! - `Microsoft-Windows-Resource-Exhaustion-Detector` 2004 "Windows successfully diagnosed a low virtual memory
//!   condition.": Microsoft Learn (archived), "Event ID 2004 — Resource Exhaustion Detector", 2010-02-02 ("warns you
//!   when the system commit charge reaches a critical level"; "This is a normal condition. No further action is
//!   required.").
//!
//! Event IDs of other providers are unrelated (on the development PC the System log holds IDs 18 and 19 of the Windows
//! Update client, Kernel-Boot, Wininit, TPM and a Bluetooth driver), so a provider and an ID always go together.

/// One kind of System-log event that Perfy reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SystemEvent {
    /// WHEA-Logger 18: a fatal hardware error (Windows stopped; the event is logged at the next start).
    FatalHardwareError,
    /// WHEA-Logger 19: a corrected hardware error reported by a processor core.
    CorrectedHardwareError,
    /// WHEA-Logger 47: a corrected hardware error of the memory.
    CorrectedMemoryError,
    /// Kernel-Power 41: Windows started again after a shutdown that was not clean (a stop error, a power cut, the
    /// power button held, a PC that stopped responding).
    UnexpectedRestart,
    /// BugCheck 1001: Windows restarted after a stop error (a blue screen).
    StopError,
    /// Display 4101: the graphics driver stopped responding and Windows reset it (Timeout Detection and Recovery).
    GraphicsDriverReset,
    /// Resource-Exhaustion-Detector 2004: the commit charge reached the level Windows calls low virtual memory.
    LowVirtualMemory,
}

/// The provider names of the stop error event (see the module documentation).
const STOP_ERROR_PROVIDERS: [&str; 2] = ["Microsoft-Windows-WER-SystemErrorReporting", "BugCheck"];

impl SystemEvent {
    /// Every kind, in code order.
    pub const ALL: [SystemEvent; 7] = [
        SystemEvent::FatalHardwareError,
        SystemEvent::CorrectedHardwareError,
        SystemEvent::CorrectedMemoryError,
        SystemEvent::UnexpectedRestart,
        SystemEvent::StopError,
        SystemEvent::GraphicsDriverReset,
        SystemEvent::LowVirtualMemory,
    ];

    /// The stored code (append-only, 1 to 255).
    pub const fn code(self) -> u8 {
        match self {
            SystemEvent::FatalHardwareError => 1,
            SystemEvent::CorrectedHardwareError => 2,
            SystemEvent::CorrectedMemoryError => 3,
            SystemEvent::UnexpectedRestart => 4,
            SystemEvent::StopError => 5,
            SystemEvent::GraphicsDriverReset => 6,
            SystemEvent::LowVirtualMemory => 7,
        }
    }

    /// The kind of a stored code; `None` for a code this build does not know (a later build's).
    pub fn from_code(code: u8) -> Option<SystemEvent> {
        SystemEvent::ALL.into_iter().find(|k| k.code() == code)
    }

    /// The provider names the event carries in the System log (the first is the one Windows 11 writes).
    pub fn providers(self) -> &'static [&'static str] {
        match self {
            SystemEvent::FatalHardwareError
            | SystemEvent::CorrectedHardwareError
            | SystemEvent::CorrectedMemoryError => &["Microsoft-Windows-WHEA-Logger"],
            SystemEvent::UnexpectedRestart => &["Microsoft-Windows-Kernel-Power"],
            SystemEvent::StopError => &STOP_ERROR_PROVIDERS,
            SystemEvent::GraphicsDriverReset => &["Display"],
            SystemEvent::LowVirtualMemory => &["Microsoft-Windows-Resource-Exhaustion-Detector"],
        }
    }

    /// The event ID.
    pub const fn event_id(self) -> u16 {
        match self {
            SystemEvent::FatalHardwareError => 18,
            SystemEvent::CorrectedHardwareError => 19,
            SystemEvent::CorrectedMemoryError => 47,
            SystemEvent::UnexpectedRestart => 41,
            SystemEvent::StopError => 1001,
            SystemEvent::GraphicsDriverReset => 4101,
            SystemEvent::LowVirtualMemory => 2004,
        }
    }

    /// The source as Event Viewer's Source column and Microsoft's pages name it: "WHEA-Logger", "Kernel-Power",
    /// "BugCheck", "Display", "Resource-Exhaustion-Detector".
    pub const fn source(self) -> &'static str {
        match self {
            SystemEvent::FatalHardwareError
            | SystemEvent::CorrectedHardwareError
            | SystemEvent::CorrectedMemoryError => "WHEA-Logger",
            SystemEvent::UnexpectedRestart => "Kernel-Power",
            SystemEvent::StopError => "BugCheck",
            SystemEvent::GraphicsDriverReset => "Display",
            SystemEvent::LowVirtualMemory => "Resource-Exhaustion-Detector",
        }
    }

    /// The event in plain words, singular and plural: ("stop error", "stop errors").
    pub const fn words(self) -> (&'static str, &'static str) {
        match self {
            SystemEvent::FatalHardwareError => ("fatal hardware error", "fatal hardware errors"),
            SystemEvent::CorrectedHardwareError => {
                ("corrected hardware error", "corrected hardware errors")
            }
            SystemEvent::CorrectedMemoryError => {
                ("corrected memory error", "corrected memory errors")
            }
            SystemEvent::UnexpectedRestart => ("unexpected restart", "unexpected restarts"),
            SystemEvent::StopError => ("stop error", "stop errors"),
            SystemEvent::GraphicsDriverReset => ("graphics driver reset", "graphics driver resets"),
            SystemEvent::LowVirtualMemory => {
                ("low virtual memory warning", "low virtual memory warnings")
            }
        }
    }

    /// The kind of an event with this provider name (compared without regard to ASCII case) and event ID; `None` for
    /// any other event.
    pub fn classify(provider: &str, event_id: u16) -> Option<SystemEvent> {
        SystemEvent::ALL.into_iter().find(|k| {
            k.event_id() == event_id
                && k.providers()
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(provider))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The codes are the stored format: append-only, never reused (storage-format.md section 10, rule 2).
    #[test]
    fn the_codes_are_stable_and_round_trip() {
        let codes: Vec<u8> = SystemEvent::ALL.iter().map(|k| k.code()).collect();
        assert_eq!(codes, [1, 2, 3, 4, 5, 6, 7]);
        for k in SystemEvent::ALL {
            assert_eq!(SystemEvent::from_code(k.code()), Some(k));
        }
        assert_eq!(SystemEvent::from_code(0), None);
        assert_eq!(SystemEvent::from_code(8), None);
        assert_eq!(SystemEvent::from_code(255), None);
    }

    /// A provider and an ID go together: the same IDs of other providers (the Windows Update client's 19, Kernel-Boot's
    /// 18, the Setup provider's 2004) are not these events.
    #[test]
    fn events_are_classified_by_provider_and_id_together() {
        let found = |p: &str, id: u16| SystemEvent::classify(p, id);
        assert_eq!(
            found("Microsoft-Windows-WHEA-Logger", 18),
            Some(SystemEvent::FatalHardwareError)
        );
        assert_eq!(
            found("Microsoft-Windows-WHEA-Logger", 19),
            Some(SystemEvent::CorrectedHardwareError)
        );
        assert_eq!(
            found("Microsoft-Windows-WHEA-Logger", 47),
            Some(SystemEvent::CorrectedMemoryError)
        );
        assert_eq!(
            found("Microsoft-Windows-Kernel-Power", 41),
            Some(SystemEvent::UnexpectedRestart)
        );
        assert_eq!(
            found("Microsoft-Windows-WER-SystemErrorReporting", 1001),
            Some(SystemEvent::StopError)
        );
        assert_eq!(found("BugCheck", 1001), Some(SystemEvent::StopError));
        assert_eq!(
            found("Display", 4101),
            Some(SystemEvent::GraphicsDriverReset)
        );
        assert_eq!(
            found("Microsoft-Windows-Resource-Exhaustion-Detector", 2004),
            Some(SystemEvent::LowVirtualMemory)
        );
        assert_eq!(
            found("microsoft-windows-kernel-power", 41),
            Some(SystemEvent::UnexpectedRestart)
        );
        for (p, id) in [
            ("Microsoft-Windows-WindowsUpdateClient", 19),
            ("Microsoft-Windows-Kernel-Boot", 18),
            ("Microsoft-Windows-Setup", 2004),
            ("Microsoft-Windows-WHEA-Logger", 17),
            ("Microsoft-Windows-Kernel-Power", 42),
            ("Application Error", 1000),
            ("", 41),
        ] {
            assert_eq!(found(p, id), None, "{p} {id}");
        }
    }

    #[test]
    fn every_kind_has_a_source_and_words() {
        for k in SystemEvent::ALL {
            assert!(!k.providers().is_empty() && !k.source().is_empty(), "{k:?}");
            let (one, many) = k.words();
            assert!(many.starts_with(one), "{k:?}");
        }
    }
}
