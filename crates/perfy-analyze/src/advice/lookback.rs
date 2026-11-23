//! How far back each Advice rule reads (#87, DEC-183): one table of the rules' lookbacks, with the store tier each
//! one reads, so that the window can warn that "with a history shorter than N days these Advice items lack
//! evidence" ([`lacking`]) and the texts that name a lookback take it from here.
//!
//! The rules measure over recorded time: shares are of labelled (recorded) seconds, recurrence counts days with
//! data, and sessions and episodes end at a gap in the data, so a period without recording (stopped, #88) shortens
//! the evidence but never changes a share or a verdict by itself. A lookback is the wall-clock window the collector
//! reads; the history choice decides whether that window's data is still kept.
//!
//! Rules not listed read the inventory only (D3, D8, D9, D10), or a lifetime counter whose increase any kept span
//! can show (D6's link errors; D16's error counts, with its latest warning and wear readings, item 410). D13 reads the
//! workload labels of the last 30 days to tell whether a game ran (T5-33).

use super::RuleId;
use perfy_model::retention::Tiers;

/// D2: days of SoC voltage samples read (`perfy-collector` `advice_cmd::SOC_DAYS`).
pub const SOC_DAYS: i64 = 30;
/// D2: length of the stability watch after a memory change (advisor.md §5).
pub const STABILITY_DAYS: i64 = 14;
/// D4: days of memory and commit samples read (`advice_cmd::MEMORY_DAYS`).
pub const MEMORY_DAYS: i64 = 7;
/// D5: the change history covers changes this recent [P].
pub const ALERT_DAYS: i64 = 7;
/// D7: days of traffic read to find the primary network interface (`advice_cmd::NETWORK_HOURS`, 24 h).
pub const NETWORK_DAYS: i64 = 1;
/// D1: days of inventory change events read for the post-change checks (`advice_cmd::CHANGE_DAYS`).
pub const CHANGE_DAYS: i64 = 400;
/// D11: UTC days of fill level and write history read per drive (`advice_drive::DRIVE_DAYS`).
pub const DRIVE_DAYS: i64 = 90;
/// D12 and D14: days of CPU and integrated-GPU telemetry read (`advice_cpu::CPU_DAYS`, cpu-support.md §7.2).
pub const CPU_DAYS: i64 = 7;
/// The telemetry rules (and D7's episodes): days of labels, sessions and episodes read
/// (`workload_cmd::WORKLOAD_DAYS`) [P].
pub const WORKLOAD_DAYS: i64 = 30;
/// D15, D4's low virtual memory warnings and the stability watch: days of System-log events read
/// (`advice_cmd::SYSTEM_LOG_DAYS`; G-01).
pub const SYSTEM_LOG_DAYS: i64 = 30;
/// D17, D18 and D19 (item 410): the newest readings of the last 24 h (the Windows disk's latest free space,
/// `advice_cmd::drive_free` since item 419, else D11's latest fill level; `advice_cmd::power_state`,
/// `advice_cmd::wired_links`).
pub const LATEST_DAYS: i64 = 1;

/// The rule, or group of rules, a lookback belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reader {
    /// A day-0 rule (advisor.md §3), with its post-change checks.
    Day0(RuleId),
    /// Every telemetry rule (`GAME.*`, `VR.*`, `BUILD.*`, `AI.*`, `RENDER.*`, `X.*`; advisor.md §6, §12.1).
    Workloads,
}

impl Reader {
    /// "D2", "telemetry".
    pub fn code(self) -> &'static str {
        match self {
            Reader::Day0(r) => r.code(),
            Reader::Workloads => "telemetry",
        }
    }

    /// The name the Advice page gives it.
    pub fn title(self) -> &'static str {
        match self {
            Reader::Day0(r) => r.title(),
            Reader::Workloads => "Workload advice",
        }
    }
}

/// Which store data a lookback reads, and so which tier of the history choice keeps it (RS-2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// Raw samples and process rows.
    Raw,
    /// Minute rollups.
    Minute,
    /// Hour rollups, label rollups, sessions, episodes and events (the System-log events among them, G-01).
    Rest,
    /// Inventory changes (kept whatever the choice).
    Always,
}

/// One lookback of the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lookback {
    pub reader: Reader,
    /// Days of data read back from now.
    pub days: i64,
    pub kept: Kept,
    /// What it checks with that data, as a phrase for the window ("the SoC voltage peak").
    pub checks: &'static str,
}

/// Every lookback, by rule.
pub const LOOKBACKS: [Lookback; 17] = [
    Lookback {
        reader: Reader::Day0(RuleId::D1),
        days: CHANGE_DAYS,
        kept: Kept::Always,
        checks: "the checks after a BIOS update",
    },
    Lookback {
        reader: Reader::Day0(RuleId::D2),
        days: SOC_DAYS,
        kept: Kept::Raw,
        checks: "the SoC voltage peak",
    },
    Lookback {
        reader: Reader::Day0(RuleId::D2),
        days: STABILITY_DAYS,
        kept: Kept::Rest,
        checks: "System-log errors after a memory change",
    },
    Lookback {
        reader: Reader::Day0(RuleId::D4),
        days: MEMORY_DAYS,
        kept: Kept::Raw,
        checks: "the memory and commit peaks",
    },
    Lookback {
        reader: Reader::Day0(RuleId::D5),
        days: ALERT_DAYS,
        kept: Kept::Always,
        checks: "recent changes of the power plan, the V-Cache service and Game Mode",
    },
    Lookback {
        reader: Reader::Day0(RuleId::D7),
        days: NETWORK_DAYS,
        kept: Kept::Raw,
        checks: "the network interface with the most traffic",
    },
    Lookback {
        reader: Reader::Day0(RuleId::D7),
        days: WORKLOAD_DAYS,
        kept: Kept::Rest,
        checks: "weak Wi-Fi and Internet-limited episodes",
    },
    Lookback {
        reader: Reader::Day0(RuleId::D11),
        days: DRIVE_DAYS,
        kept: Kept::Minute,
        checks: "long writes on a full SSD against its emptier days",
    },
    Lookback {
        reader: Reader::Day0(RuleId::D12),
        days: CPU_DAYS,
        kept: Kept::Raw,
        checks: "the integrated graphics' use",
    },
    Lookback {
        reader: Reader::Day0(RuleId::D13),
        days: WORKLOAD_DAYS,
        kept: Kept::Rest,
        checks: "the time spent gaming",
    },
    Lookback {
        reader: Reader::Day0(RuleId::D14),
        days: CPU_DAYS,
        kept: Kept::Raw,
        checks: "the power limits and throttling",
    },
    Lookback {
        reader: Reader::Workloads,
        days: WORKLOAD_DAYS,
        kept: Kept::Rest,
        checks: "each workload's labelled time, sessions and episodes",
    },
    Lookback {
        reader: Reader::Workloads,
        days: WORKLOAD_DAYS,
        kept: Kept::Raw,
        checks: "the frame-rate headroom of capped games and the stress-tool check",
    },
    Lookback {
        reader: Reader::Day0(RuleId::D15),
        days: SYSTEM_LOG_DAYS,
        kept: Kept::Rest,
        checks: "stop errors, unexpected restarts, graphics driver resets and fatal hardware errors",
    },
    Lookback {
        reader: Reader::Day0(RuleId::D17),
        days: LATEST_DAYS,
        kept: Kept::Raw,
        checks: "the free space of the disk that holds Windows",
    },
    Lookback {
        reader: Reader::Day0(RuleId::D18),
        days: LATEST_DAYS,
        kept: Kept::Raw,
        checks: "the power mode and Energy saver",
    },
    Lookback {
        reader: Reader::Day0(RuleId::D19),
        days: LATEST_DAYS,
        kept: Kept::Raw,
        checks: "the link speed of the wired network adapters",
    },
];

/// The days `tiers` keep of the data a lookback reads; `None`: kept forever.
fn kept_days(kept: Kept, tiers: &Tiers) -> Option<i64> {
    match kept {
        Kept::Raw => tiers.raw_days,
        Kept::Minute => tiers.minute_days,
        Kept::Rest => tiers.rest_days,
        Kept::Always => None,
    }
}

/// The lookbacks whose data a history kept with `tiers` does not reach back to: their items lack evidence (or
/// have less of it) with that choice. In table order.
pub fn lacking(tiers: &Tiers) -> Vec<&'static Lookback> {
    LOOKBACKS
        .iter()
        .filter(|l| kept_days(l.kept, tiers).is_some_and(|kept| kept < l.days))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_model::retention::Choice;

    fn codes(choice: Choice) -> Vec<(&'static str, i64)> {
        lacking(&choice.tiers())
            .iter()
            .map(|l| (l.reader.code(), l.days))
            .collect()
    }

    #[test]
    fn one_day_lacks_every_lookback_of_more_than_a_day() {
        assert_eq!(
            codes(Choice::OneDay),
            [
                ("D2", 30),
                ("D2", 14),
                ("D4", 7),
                ("D7", 30),
                ("D11", 90),
                ("D12", 7),
                ("D13", 30),
                ("D14", 7),
                ("telemetry", 30),
                ("telemetry", 30),
                ("D15", 30)
            ]
        );
    }

    #[test]
    fn one_week_keeps_the_seven_day_lookbacks() {
        assert_eq!(
            codes(Choice::OneWeek),
            [
                ("D2", 30),
                ("D2", 14),
                ("D7", 30),
                ("D11", 90),
                ("D13", 30),
                ("telemetry", 30),
                ("telemetry", 30),
                ("D15", 30)
            ]
        );
    }

    #[test]
    fn one_month_lacks_only_the_ssd_fill_history() {
        assert_eq!(codes(Choice::OneMonth), [("D11", 90)]);
    }

    #[test]
    fn a_year_or_more_lacks_nothing() {
        for c in [
            Choice::OneYear,
            Choice::TwoYears,
            Choice::KeepSummaries,
            Choice::KeepEverything,
        ] {
            assert!(codes(c).is_empty(), "{c:?}");
        }
    }

    /// Inventory changes are kept whatever the choice: their lookbacks never lack. The System-log events are kept
    /// with the history tier since they are stored (G-01).
    #[test]
    fn what_every_choice_keeps_never_lacks() {
        let none = Tiers {
            raw_days: Some(0),
            minute_days: Some(0),
            rest_days: Some(0),
        };
        let kept: Vec<&Lookback> = LOOKBACKS
            .iter()
            .filter(|l| !lacking(&none).contains(l))
            .collect();
        assert!(kept.iter().all(|l| l.kept == Kept::Always), "{kept:?}");
        assert_eq!(kept.len(), 2);
    }

    /// Item 410: D17, D18 and D19 read the newest readings of the last day, which every history choice keeps; D16 reads
    /// lifetime counts, as D6 does, and is not listed.
    #[test]
    fn the_checks_of_the_latest_readings_never_lack() {
        let latest: Vec<&str> = LOOKBACKS
            .iter()
            .filter(|l| l.days == LATEST_DAYS && l.kept == Kept::Raw)
            .map(|l| l.reader.code())
            .collect();
        assert_eq!(latest, ["D7", "D17", "D18", "D19"]);
        for c in Choice::all() {
            assert!(
                lacking(&c.tiers())
                    .iter()
                    .all(|l| !matches!(l.reader.code(), "D16" | "D17" | "D18" | "D19")),
                "{c:?}"
            );
        }
    }

    #[test]
    fn every_lookback_reads_at_least_a_day_and_says_what_it_checks() {
        for l in &LOOKBACKS {
            assert!(l.days >= 1, "{l:?}");
            assert!(
                !l.checks.is_empty() && !l.reader.title().is_empty(),
                "{l:?}"
            );
        }
    }
}
