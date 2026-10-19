//! The `Health` message of the UI pipe (protocol 3; docs/design/ipc.md §6.4): what `Diagnostics` does not carry
//! for the Perfy health card (UIR-34) and for gate runs: the database's page and freelist counts (M10.9), the
//! classifier's counters, among them the refused foreground reports and frame targets, and the frame-timing
//! capture's gone targets, unconfirmed rows and failed session stops (SG4-F07, R2-F01), and the store's
//! disk-full and error flags. Counters count since the collector started.

use crate::codec::wire_struct;

/// `PRAGMA page_size`, `page_count` and `freelist_count` of the database (pages still in the WAL included).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageCounts {
    pub page_size: u64,
    pub page_count: u64,
    pub freelist_count: u64,
}

wire_struct!(PageCounts {
    page_size: plain,
    page_count: plain,
    freelist_count: plain,
});

/// The online classifier's counters (seconds and label frames).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnalyticsCounters {
    /// Seconds queued for the classifier.
    pub queued: u64,
    /// Seconds dropped because its queue was full.
    pub dropped: u64,
    /// Label frames written.
    pub written: u64,
    /// Label frames or registrations the writer refused.
    pub errors: u64,
    /// Foreground reports refused (M8.18, M8.19).
    pub foreground_refused: u64,
    /// Frame targets withheld (M8.19).
    pub targets_refused: u64,
}

wire_struct!(AnalyticsCounters {
    queued: plain,
    dropped: plain,
    written: plain,
    errors: plain,
    foreground_refused: plain,
    targets_refused: plain,
});

/// The frame-timing capture's counters (SG4-F02, SG4-F07).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameTimingCounters {
    /// Targets found gone (their (PID, CreateTime) left the snapshot).
    pub targets_gone: u64,
    /// Rows dropped because their target could not be confirmed.
    pub unconfirmed: u64,
    /// Session stops that failed after a child failed.
    pub session_stop_failures: u64,
}

wire_struct!(FrameTimingCounters {
    targets_gone: plain,
    unconfirmed: plain,
    session_stop_failures: plain,
});

/// The reply to `Health`. `pages` is `None` when the store could not be read; `analytics` without the online
/// classifier, `frame_timing` without the frame-timing capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HealthReply {
    pub pages: Option<PageCounts>,
    pub analytics: Option<AnalyticsCounters>,
    pub frame_timing: Option<FrameTimingCounters>,
    /// Commits fail with SQLITE_FULL: samples are kept in memory.
    pub disk_full: bool,
    /// The writer thread reported an error (the service log has it).
    pub store_error: bool,
}

wire_struct!(HealthReply {
    pages: plain,
    analytics: plain,
    frame_timing: plain,
    disk_full: plain,
    store_error: plain,
});
