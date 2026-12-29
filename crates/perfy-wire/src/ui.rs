//! Message set of the UI pipe (docs/design/ipc.md §6.3, §6.4), also used by console hosts: v1 (M3a), v2 (M7b:
//! `Annotate`, `Mark`, `Advice`, `Compare`), v3 (`Processes`, `Timeline`, `Explain`, `Health` and
//! `QuerySeriesMeans`), v4 (`Sessions`), v5 (`AdviceStatus`), v6 (`QuerySeriesCoverage`), v7 (`Settings`,
//! `SetRetention`, `SetRecording`), v8 (`HistorySpan`), v9 (`QueryRecords`), v10 (`TimelineNotRead`) and v11
//! (`QuerySeriesNotRead`, `QuerySeriesCoverageNotRead`). Each version only adds tags: the layouts of the earlier
//! messages are unchanged, so a client of protocol 11 decodes every message of a protocol 2 to 10 server.
//!
//! A client message is `tag, req_id, body`; a reply is `tag, req_id, body`; a push is `tag, sub_id, body`;
//! an error is `0xFF, optional req_id, code, detail`. Client tags are `0x01..=0x7F`, server tags
//! `0x80..=0xFF`, so a message sent in the wrong direction is refused as an unknown tag. The layouts of
//! `Hello` (0x01), `HelloAck` (0x81) and `Error` (0xFF) are frozen across protocol versions, so that a
//! version mismatch can always be detected and reported.

use crate::codec::{
    DecodeError, EncodeError, Reader, Wire, Writer, decode_list, decode_text, encode_list,
    encode_text, from_bytes, to_bytes, varint_len, wire_enum, wire_struct, zigzag,
};
use crate::frame::{
    MAX_REQUEST_PAYLOAD, MAX_RESPONSE_PAYLOAD, PREFIX_LEN, frame, prefix_for, unframe,
};
use crate::model::MAX_DETAIL;
use perfy_model::frame::GroupFrame;
use perfy_model::identity::{SeriesDesc, SeriesId, SourceName};
use perfy_model::status::SourceStatus;
use perfy_model::time::Timestamp;
use std::fmt;

/// Protocol version of this build; must equal the server's exactly (§2.3). Version 2 (M7b) adds `Annotate`, `Mark`,
/// `Advice` and `Compare`; version 3 adds `Processes`, `Timeline`, `Explain`, `Health` and `QuerySeriesMeans` (UIR-23
/// to UIR-40, UIR-D16); version 4 adds `Sessions` (SESSIONS-PAGE); version 5 adds `AdviceStatus` (ADVICE-BG); version 6
/// adds `QuerySeriesCoverage` (POWER-COVERAGE); version 7 adds `Settings`, `SetRetention` and `SetRecording` (#87, #88:
/// the first requests that change the service's configuration); version 8 adds `HistorySpan` (item 219: the oldest data
/// per retention tier); version 9 adds `QueryRecords` (item 479, DEC-251: the highest 1-minute mean of groups of series
/// since their component last changed); version 10 adds `TimelineNotRead` (item 531: the Timeline reply with the spans
/// whose stored labels were not read); version 11 adds `QuerySeriesNotRead` and `QuerySeriesCoverageNotRead` (item 585:
/// the chart replies with the spans of each series whose stored data were not read).
pub const PROTO_VERSION: u32 = 11;

/// The protocol before [`PROTO_VERSION`]: its messages are a subset of this build's, with the same layouts, so a
/// client of this build can talk to a server of that protocol by sending a `Hello` of that version (the UI does
/// when the server states it in its refusal, with the same build id).
pub const PREVIOUS_PROTO_VERSION: u32 = 10;

/// The oldest protocol a client of this build still speaks after a refusal (every version from it up to
/// [`PREVIOUS_PROTO_VERSION`] only lacks tags).
pub const OLDEST_PROTO_VERSION: u32 = 2;

/// Longest build id in bytes.
pub const MAX_BUILD_ID: usize = 64;
/// Most series ids in one `QuerySeries`.
pub const MAX_QUERY_IDS: usize = 64;
/// Most pixel columns in one `QuerySeries`.
pub const MAX_QUERY_PX: u16 = 8192;
/// Most series ids in one `Subscribe` (use `SeriesSelection::All` for everything).
pub const MAX_SUBSCRIBE_IDS: usize = 1024;
/// Most sources in a `Status` or `Diagnostics` reply.
pub const MAX_SOURCES: usize = 256;
/// Most entries in a `Catalog` reply.
pub const MAX_CATALOG_SERIES: usize = 16_384;
/// Most items in an inventory snapshot.
pub const MAX_INVENTORY_ITEMS: usize = 4096;
/// Longest inventory key in bytes.
pub const MAX_INVENTORY_KEY: usize = 96;
/// Longest inventory value in bytes.
pub const MAX_INVENTORY_VALUE: usize = 1024;
/// Most gaps per series in a `SeriesData` reply.
pub const MAX_GAPS: usize = 1024;
/// Longest annotation text in characters (ipc.md §6.2).
pub const MAX_ANNOTATION_CHARS: usize = 120;
/// Longest annotation text in bytes (120 characters of up to 4 bytes).
pub const MAX_ANNOTATION_BYTES: usize = 480;
/// Longest mark label in bytes.
pub const MAX_LABEL: usize = 64;

/// Invalid text for a [`BuildId`] or an [`InventoryKey`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidText(pub &'static str);

impl fmt::Display for InvalidText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for InvalidText {}

/// Identifies one build of all Perfy binaries (product version and revision): 1 to 64 printable ASCII
/// characters without spaces.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BuildId(String);

impl BuildId {
    pub fn new(text: &str) -> Result<BuildId, InvalidText> {
        if (1..=MAX_BUILD_ID).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_graphic()) {
            Ok(BuildId(text.to_owned()))
        } else {
            Err(InvalidText(
                "build ids are 1 to 64 printable ASCII characters",
            ))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Wire for BuildId {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        encode_text(w, &self.0, "build id", MAX_BUILD_ID)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let text = decode_text(r, "build id", MAX_BUILD_ID)?;
        BuildId::new(&text).map_err(|_| DecodeError::Invalid("build id"))
    }
}

/// An inventory item key: lower-case dotted words of `a-z`, `0-9` and `_`, at most 96 bytes
/// (for example `bios.version`, `dimm.0.part_number`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InventoryKey(String);

impl InventoryKey {
    pub fn new(text: &str) -> Result<InventoryKey, InvalidText> {
        let ok = (1..=MAX_INVENTORY_KEY).contains(&text.len())
            && text.split('.').all(|w| {
                !w.is_empty()
                    && w.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            });
        if ok {
            Ok(InventoryKey(text.to_owned()))
        } else {
            Err(InvalidText("inventory keys are lower-case dotted words"))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Wire for InventoryKey {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        encode_text(w, &self.0, "inventory key", MAX_INVENTORY_KEY)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let text = decode_text(r, "inventory key", MAX_INVENTORY_KEY)?;
        InventoryKey::new(&text).map_err(|_| DecodeError::Invalid("inventory key"))
    }
}

wire_enum! {
    /// Kind of client announced in `Hello`; each pipe allows only some kinds.
    pub enum ClientKind: u8, "client kind" {
        /// The `perfy.exe` user interface.
        Ui = 1,
        /// A `perfy.exe` command-line client (`status`, `doctor`, `report`, `export`).
        Cli = 2,
        /// `perfy-agent.exe` (agent pipe, M3b).
        Agent = 3,
    }
}

wire_enum! {
    /// Error codes (append-only; never renumbered).
    pub enum ErrorCode: u16, "error code" {
        /// `proto_version` or `build_id` differs from the server's.
        ProtocolMismatch = 1,
        /// The client kind is not allowed on this pipe.
        ClientKindNotAllowed = 2,
        /// A request arrived before an accepted `Hello`, or `Hello` came twice.
        HelloRequired = 3,
        /// The message could not be decoded.
        Malformed = 4,
        /// The frame or the reply exceeds its size cap.
        TooLarge = 5,
        /// The request is well-formed but its arguments are not acceptable (for example `from > to`).
        BadRequest = 6,
        /// A series id is not in the catalogue.
        UnknownSeries = 7,
        /// A per-caller quota was exceeded.
        QuotaExceeded = 8,
        /// The request timed out (query interrupted).
        Timeout = 9,
        /// The request was cancelled by `Cancel`.
        Cancelled = 10,
        /// The service cannot answer now (starting, stopping, storage unavailable).
        Unavailable = 11,
        /// An internal error; the detail says more.
        Internal = 12,
        /// The caller may not make this request: a configuration change from a SID other than a configured reader
        /// (protocol 7, ipc.md §6.2).
        NotAllowed = 13,
    }
}

wire_enum! {
    /// Service state reported by `Status`.
    pub enum ServiceState: u8, "service state" {
        Starting = 1,
        Running = 2,
        Stopping = 3,
    }
}

wire_enum! {
    /// Storage tier a `QuerySeries` reply was computed from (docs/design/storage.md §10-§11).
    pub enum Tier: u8, "tier" {
        /// Raw samples.
        Raw = 1,
        /// L1 rollups (60 s).
        Minute = 2,
        /// L2 rollups (3600 s).
        Hour = 3,
    }
}

wire_enum! {
    /// Why data is missing in a time range (docs/design/storage.md §5).
    pub enum GapReason: u8, "gap reason" {
        Unknown = 1,
        Suspend = 2,
        ServiceStopped = 3,
        Crash = 4,
        DiskFull = 5,
        TimeStep = 6,
        /// Recording was stopped from Settings (#88).
        RecordingStopped = 7,
    }
}

wire_enum! {
    /// What an annotation records.
    pub enum AnnotationKind: u8, "annotation kind" {
        /// A free note on a time range.
        Note = 1,
        /// A change the user made (a setting, a part, a driver) at the start of the range.
        Change = 2,
    }
}

wire_enum! {
    /// The two ends of a mark.
    pub enum MarkAction: u8, "mark action" {
        Start = 1,
        Stop = 2,
    }
}

/// The text of an annotation: 1 to 120 characters (at most 480 bytes) without control, bidirectional or
/// invisible format characters (`perfy_model::sanitize::needs_escape`), with at least one visible character
/// (`perfy_model::sanitize::is_visible`: not only spaces or blank glyphs such as U+2800). The text is still escaped wherever it
/// is shown: it is the caller's input.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AnnotationText(String);

impl AnnotationText {
    pub fn new(text: &str) -> Result<AnnotationText, InvalidText> {
        let chars = text.chars().count();
        let ok = (1..=MAX_ANNOTATION_CHARS).contains(&chars)
            && text.len() <= MAX_ANNOTATION_BYTES
            && !text.chars().any(perfy_model::sanitize::needs_escape)
            && text.chars().any(perfy_model::sanitize::is_visible);
        if ok {
            Ok(AnnotationText(text.to_owned()))
        } else {
            Err(InvalidText(
                "annotation texts are 1 to 120 visible characters without control characters",
            ))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Wire for AnnotationText {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        encode_text(w, &self.0, "annotation text", MAX_ANNOTATION_BYTES)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let text = decode_text(r, "annotation text", MAX_ANNOTATION_BYTES)?;
        AnnotationText::new(&text).map_err(|_| DecodeError::Invalid("annotation text"))
    }
}

/// The label of a mark or of a `perfy run`: 1 to 64 bytes of ASCII letters, digits, space and `-_.:+`, not
/// starting or ending with a space (labels are compared exactly, for example by Compare).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MarkLabel(String);

impl MarkLabel {
    pub fn new(text: &str) -> Result<MarkLabel, InvalidText> {
        let ok = (1..=MAX_LABEL).contains(&text.len())
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b" -_.:+".contains(&b))
            && !text.starts_with(' ')
            && !text.ends_with(' ');
        if ok {
            Ok(MarkLabel(text.to_owned()))
        } else {
            Err(InvalidText(
                "labels are 1 to 64 ASCII letters, digits, spaces and -_.:+ without a leading or trailing space",
            ))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Wire for MarkLabel {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        encode_text(w, &self.0, "mark label", MAX_LABEL)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let text = decode_text(r, "mark label", MAX_LABEL)?;
        MarkLabel::new(&text).map_err(|_| DecodeError::Invalid("mark label"))
    }
}

/// `Annotate{from, to, kind, text}` (ipc.md §6.2): a short note on `[from, to]` (`from == to`: an instant).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Annotation {
    pub from: Timestamp,
    pub to: Timestamp,
    pub kind: AnnotationKind,
    pub text: AnnotationText,
}

impl Wire for Annotation {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if self.from > self.to {
            return Err(EncodeError::Invalid("annotation ends before it starts"));
        }
        self.from.encode(w)?;
        self.to.encode(w)?;
        self.kind.encode(w)?;
        self.text.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let from = Timestamp::decode(r)?;
        let to = Timestamp::decode(r)?;
        let kind = AnnotationKind::decode(r)?;
        let text = AnnotationText::decode(r)?;
        if from > to {
            return Err(DecodeError::Invalid("annotation ends before it starts"));
        }
        Ok(Annotation {
            from,
            to,
            kind,
            text,
        })
    }
}

/// What `perfy run` measured: wall time, exit code and the CPU time of the process tree (`None` when the
/// job accounting was not available).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunResult {
    pub wall_us: u64,
    pub exit_code: u32,
    pub cpu_us: Option<u64>,
}

wire_struct!(RunResult {
    wall_us: plain,
    exit_code: plain,
    cpu_us: plain,
});

/// The process at the root of a `perfy run` command tree (DEC-99 item 4): `perfy` itself, whose descendants are
/// the command's processes. CreateTime is the FILETIME of the process (100 ns since 1601), as the process
/// snapshot reports it, so that a reused PID is never taken for the root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunRoot {
    pub pid: u32,
    pub create_time: i64,
}

wire_struct!(RunRoot {
    pid: plain,
    create_time: plain,
});

wire_enum! {
    /// The workload a `perfy run` start mark names for its tree (DEC-172); without one the tree is BUILD. The codes
    /// are the workload codes of analytics.md §4.
    pub enum RunWorkload: u8, "run workload" {
        Render = 8,
    }
}

/// `Mark{start|stop, label}` (ipc.md §6.2); a stop sent by `perfy run` carries the run's result, and both marks
/// of `perfy run` carry the root of its process tree (DEC-99 item 4); the start mark of `perfy run --workload
/// render` carries the workload (DEC-172).
///
/// Wire layout: the action code (1 start, 2 stop; 3 start with root, 4 stop with root; 5 start with root and a
/// workload), the label, the run result option, then the root when the code says so, then the workload for code
/// 5. A workload belongs to a start mark with a root. Codes 1 and 2 are the marks of M7b unchanged, so a client
/// of M7b and this build agree on protocol 2; a collector of M7b refuses codes 3 and 4 as an unknown action,
/// and `perfy run` then sends its mark again without the root. Every value has one encoding, and no message
/// is a prefix of another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    pub action: MarkAction,
    pub label: MarkLabel,
    pub run: Option<RunResult>,
    pub root: Option<RunRoot>,
    /// `None`: BUILD, the workload of every run before DEC-172.
    pub workload: Option<RunWorkload>,
}

impl Wire for Mark {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if self.action == MarkAction::Start && self.run.is_some() {
            return Err(EncodeError::Invalid("a run result belongs to a stop mark"));
        }
        if self.workload.is_some() && (self.action != MarkAction::Start || self.root.is_none()) {
            return Err(EncodeError::Invalid(
                "a run workload belongs to a start mark with a root",
            ));
        }
        let code: u8 = match (self.action, self.root.is_some(), self.workload.is_some()) {
            (MarkAction::Start, true, true) => 5,
            (MarkAction::Start, false, _) => 1,
            (MarkAction::Stop, false, _) => 2,
            (MarkAction::Start, true, false) => 3,
            (MarkAction::Stop, true, _) => 4,
        };
        w.u8(code);
        self.label.encode(w)?;
        self.run.encode(w)?;
        if let Some(root) = &self.root {
            root.encode(w)?;
        }
        match self.workload {
            Some(workload) => workload.encode(w),
            None => Ok(()),
        }
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let code = r.u8()?;
        let (action, with_root) = match code {
            1 => (MarkAction::Start, false),
            2 => (MarkAction::Stop, false),
            3 | 5 => (MarkAction::Start, true),
            4 => (MarkAction::Stop, true),
            other => {
                return Err(DecodeError::UnknownTag {
                    what: "mark action",
                    tag: u64::from(other),
                });
            }
        };
        let label = MarkLabel::decode(r)?;
        let run = Option::<RunResult>::decode(r)?;
        if action == MarkAction::Start && run.is_some() {
            return Err(DecodeError::Invalid("a run result belongs to a stop mark"));
        }
        let root = if with_root {
            Some(RunRoot::decode(r)?)
        } else {
            None
        };
        let workload = if code == 5 {
            Some(RunWorkload::decode(r)?)
        } else {
            None
        };
        Ok(Mark {
            action,
            label,
            run,
            root,
            workload,
        })
    }
}

/// First message on every connection (§2.3). Frozen layout: `proto_version` (varint), `build_id`
/// (text), `client_kind` (one byte).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    pub proto_version: u32,
    pub build_id: BuildId,
    pub client_kind: ClientKind,
}

wire_struct!(Hello {
    proto_version: plain,
    build_id: plain,
    client_kind: plain,
});

impl Hello {
    /// The server-side check: exact protocol version and build, and a client kind allowed on the pipe.
    pub fn check(
        &self,
        proto_version: u32,
        build_id: &BuildId,
        allowed: &[ClientKind],
    ) -> Result<(), ErrorCode> {
        if self.proto_version != proto_version || self.build_id != *build_id {
            return Err(ErrorCode::ProtocolMismatch);
        }
        if !allowed.contains(&self.client_kind) {
            return Err(ErrorCode::ClientKindNotAllowed);
        }
        Ok(())
    }
}

/// Reply to an accepted `Hello`: the server's own version and build. Frozen layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelloAck {
    pub proto_version: u32,
    pub build_id: BuildId,
}

wire_struct!(HelloAck {
    proto_version: plain,
    build_id: plain,
});

/// `QuerySeries{ids ≤ 64, from, to, px ≤ 8192}` (§6.3). `px` is at least 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesQuery {
    pub ids: Vec<SeriesId>,
    pub from: Timestamp,
    pub to: Timestamp,
    pub px: u16,
}

impl Wire for SeriesQuery {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if !(1..=MAX_QUERY_PX).contains(&self.px) {
            return Err(EncodeError::TooLarge {
                what: "pixel columns",
                max: u64::from(MAX_QUERY_PX),
            });
        }
        encode_list(w, &self.ids, "query series ids", MAX_QUERY_IDS)?;
        self.from.encode(w)?;
        self.to.encode(w)?;
        self.px.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let ids = decode_list(r, "query series ids", MAX_QUERY_IDS)?;
        let from = Timestamp::decode(r)?;
        let to = Timestamp::decode(r)?;
        let px = u16::decode(r)?;
        if !(1..=MAX_QUERY_PX).contains(&px) {
            return Err(DecodeError::TooLarge {
                what: "pixel columns",
                max: u64::from(MAX_QUERY_PX),
            });
        }
        Ok(SeriesQuery { ids, from, to, px })
    }
}

/// What a `Subscribe` covers: tag 1 = all series, tag 2 = a list of at most 1024 ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeriesSelection {
    All,
    Ids(Vec<SeriesId>),
}

impl Wire for SeriesSelection {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        match self {
            SeriesSelection::All => {
                w.u8(1);
                Ok(())
            }
            SeriesSelection::Ids(ids) => {
                w.u8(2);
                encode_list(w, ids, "subscribed series ids", MAX_SUBSCRIBE_IDS)
            }
        }
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match r.u8()? {
            1 => Ok(SeriesSelection::All),
            2 => Ok(SeriesSelection::Ids(decode_list(
                r,
                "subscribed series ids",
                MAX_SUBSCRIBE_IDS,
            )?)),
            other => Err(DecodeError::UnknownTag {
                what: "series selection",
                tag: u64::from(other),
            }),
        }
    }
}

/// A request of the UI message set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Hello(Hello),
    Status,
    /// `quick_check`: also run SQLite `quick_check` (on demand only).
    Diagnostics {
        quick_check: bool,
    },
    /// The catalogue, if the client's `epoch` is older than the server's.
    Catalog {
        epoch: u64,
    },
    Inventory,
    QuerySeries(SeriesQuery),
    Subscribe(SeriesSelection),
    Unsubscribe {
        sub_id: u64,
    },
    /// Cancels the request with this `req_id`.
    Cancel {
        req_id: u64,
    },
    /// Stores a short annotation with the caller's SID (v2; answered with `Ack`).
    Annotate(Annotation),
    /// Stores a start or stop mark with the caller's SID (v2; answered with `Ack`).
    Mark(Mark),
    /// The day-0 and telemetry advice as of `at` (`None`: now) (v2).
    Advice {
        at: Option<Timestamp>,
    },
    /// Compare statistics of two windows (v2).
    Compare(crate::advice::CompareRequest),
    /// The process rows of the latest tick (v3, UIR-39).
    Processes,
    /// The labels, episodes, sessions and events of a range (v3, UIR-40).
    Timeline(crate::timeline::TimelineRequest),
    /// The Explain trace of one second (v3, UIR-40).
    Explain {
        at: Timestamp,
    },
    /// Page counts and the collector's refusal and failure counters (v3, UIR-34, SG4-F07).
    Health,
    /// `QuerySeries` with the mean of every column (v3, UIR-D16).
    QuerySeriesMeans(SeriesQuery),
    /// The workload sessions and events of a range (v4, SESSIONS-PAGE).
    Sessions(crate::sessions::SessionsRequest),
    /// The state and part times of the service's Advice evaluation (v5, ADVICE-BG).
    AdviceStatus,
    /// `QuerySeriesMeans` with each series' sampling period and each column's sample count (v6, POWER-COVERAGE).
    QuerySeriesCoverage(SeriesQuery),
    /// The history size, recording state and measured profile (v7, #87, #88); answered with `Settings`.
    Settings,
    /// Changes how much history the service keeps (v7, #87): reader SIDs only, rate-limited; answered with
    /// `Settings`.
    SetRetention {
        choice: perfy_model::retention::Choice,
    },
    /// Stops (`false`) or restarts (`true`) recording (v7, #88): reader SIDs only, rate-limited; answered with
    /// `Settings`.
    SetRecording {
        on: bool,
    },
    /// The oldest data the store holds per retention tier (v8, item 219); answered with `HistorySpan`. Any client.
    HistorySpan,
    /// The highest 1-minute mean of each group of series since its component last changed (v9, item 479, DEC-251);
    /// answered with `Records`. Any client; one of the caller's costly store reads.
    QueryRecords(crate::records::RecordsQuery),
    /// `Timeline` answered with `TimelineNotRead`: the same reply and the spans of the range whose stored labels were
    /// not read (v10, item 531). Any client; one of the caller's costly store reads.
    TimelineNotRead(crate::timeline::TimelineRequest),
    /// `QuerySeries` answered with `SeriesDataNotRead`: the same reply and, per series, the spans of the range whose
    /// stored data were not read (v11, item 585). Any client; one of the caller's costly store reads.
    QuerySeriesNotRead(SeriesQuery),
    /// `QuerySeriesCoverage` answered with `SeriesCoverageNotRead`: the same reply and the spans of
    /// [`Request::QuerySeriesNotRead`] (v11, item 585). `QuerySeriesMeans` has no such form: its reply is this one
    /// without the counts ([`SeriesCoverage::into_means`]). Any client; one of the caller's costly store reads.
    QuerySeriesCoverageNotRead(SeriesQuery),
}

const TAG_HELLO: u8 = 0x01;
const TAG_STATUS: u8 = 0x02;
const TAG_DIAGNOSTICS: u8 = 0x03;
const TAG_CATALOG: u8 = 0x04;
const TAG_INVENTORY: u8 = 0x05;
const TAG_QUERY_SERIES: u8 = 0x06;
const TAG_SUBSCRIBE: u8 = 0x07;
const TAG_UNSUBSCRIBE: u8 = 0x08;
const TAG_CANCEL: u8 = 0x09;
const TAG_ANNOTATE: u8 = 0x0A;
const TAG_MARK: u8 = 0x0B;
const TAG_ADVICE: u8 = 0x0C;
const TAG_COMPARE: u8 = 0x0D;
const TAG_PROCESSES: u8 = 0x0E;
const TAG_TIMELINE: u8 = 0x0F;
const TAG_EXPLAIN: u8 = 0x10;
const TAG_HEALTH: u8 = 0x11;
const TAG_QUERY_SERIES_MEANS: u8 = 0x12;
const TAG_SESSIONS: u8 = 0x13;
const TAG_ADVICE_STATUS: u8 = 0x14;
const TAG_QUERY_SERIES_COVERAGE: u8 = 0x15;
const TAG_SETTINGS: u8 = 0x16;
const TAG_SET_RETENTION: u8 = 0x17;
const TAG_SET_RECORDING: u8 = 0x18;
const TAG_HISTORY_SPAN: u8 = 0x19;
const TAG_QUERY_RECORDS: u8 = 0x1A;
const TAG_TIMELINE_NOT_READ: u8 = 0x1B;
const TAG_QUERY_SERIES_NOT_READ: u8 = 0x1C;
const TAG_QUERY_SERIES_COVERAGE_NOT_READ: u8 = 0x1D;

const TAG_HELLO_ACK: u8 = 0x81;
const TAG_STATUS_REPLY: u8 = 0x82;
const TAG_DIAGNOSTICS_REPLY: u8 = 0x83;
const TAG_CATALOG_REPLY: u8 = 0x84;
const TAG_INVENTORY_REPLY: u8 = 0x85;
const TAG_SERIES_DATA: u8 = 0x86;
const TAG_SUBSCRIBED: u8 = 0x87;
const TAG_ACK: u8 = 0x88;
const TAG_ADVICE_REPLY: u8 = 0x89;
const TAG_COMPARE_REPLY: u8 = 0x8A;
const TAG_PROCESSES_REPLY: u8 = 0x8B;
const TAG_TIMELINE_REPLY: u8 = 0x8C;
const TAG_EXPLAIN_REPLY: u8 = 0x8D;
const TAG_HEALTH_REPLY: u8 = 0x8E;
const TAG_SERIES_MEANS: u8 = 0x8F;
const TAG_SESSIONS_REPLY: u8 = 0x90;
const TAG_ADVICE_STATUS_REPLY: u8 = 0x91;
const TAG_SERIES_COVERAGE: u8 = 0x92;
const TAG_SETTINGS_REPLY: u8 = 0x93;
const TAG_HISTORY_SPAN_REPLY: u8 = 0x94;
const TAG_RECORDS_REPLY: u8 = 0x95;
const TAG_TIMELINE_NOT_READ_REPLY: u8 = 0x96;
const TAG_SERIES_DATA_NOT_READ: u8 = 0x97;
const TAG_SERIES_COVERAGE_NOT_READ: u8 = 0x98;
const TAG_LIVE_FRAME: u8 = 0xC0;
const TAG_LAGGED: u8 = 0xC1;
const TAG_ERROR: u8 = 0xFF;

/// A client-to-server message: a request and the `req_id` its reply echoes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientMessage {
    pub req_id: u64,
    pub request: Request,
}

impl Wire for ClientMessage {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        let tag = match &self.request {
            Request::Hello(_) => TAG_HELLO,
            Request::Status => TAG_STATUS,
            Request::Diagnostics { .. } => TAG_DIAGNOSTICS,
            Request::Catalog { .. } => TAG_CATALOG,
            Request::Inventory => TAG_INVENTORY,
            Request::QuerySeries(_) => TAG_QUERY_SERIES,
            Request::Subscribe(_) => TAG_SUBSCRIBE,
            Request::Unsubscribe { .. } => TAG_UNSUBSCRIBE,
            Request::Cancel { .. } => TAG_CANCEL,
            Request::Annotate(_) => TAG_ANNOTATE,
            Request::Mark(_) => TAG_MARK,
            Request::Advice { .. } => TAG_ADVICE,
            Request::Compare(_) => TAG_COMPARE,
            Request::Processes => TAG_PROCESSES,
            Request::Timeline(_) => TAG_TIMELINE,
            Request::Explain { .. } => TAG_EXPLAIN,
            Request::Health => TAG_HEALTH,
            Request::QuerySeriesMeans(_) => TAG_QUERY_SERIES_MEANS,
            Request::Sessions(_) => TAG_SESSIONS,
            Request::AdviceStatus => TAG_ADVICE_STATUS,
            Request::QuerySeriesCoverage(_) => TAG_QUERY_SERIES_COVERAGE,
            Request::Settings => TAG_SETTINGS,
            Request::SetRetention { .. } => TAG_SET_RETENTION,
            Request::SetRecording { .. } => TAG_SET_RECORDING,
            Request::HistorySpan => TAG_HISTORY_SPAN,
            Request::QueryRecords(_) => TAG_QUERY_RECORDS,
            Request::TimelineNotRead(_) => TAG_TIMELINE_NOT_READ,
            Request::QuerySeriesNotRead(_) => TAG_QUERY_SERIES_NOT_READ,
            Request::QuerySeriesCoverageNotRead(_) => TAG_QUERY_SERIES_COVERAGE_NOT_READ,
        };
        w.u8(tag);
        self.req_id.encode(w)?;
        match &self.request {
            Request::Hello(hello) => hello.encode(w),
            Request::Status
            | Request::Inventory
            | Request::Processes
            | Request::Health
            | Request::AdviceStatus
            | Request::Settings
            | Request::HistorySpan => Ok(()),
            Request::Diagnostics { quick_check } => quick_check.encode(w),
            Request::Catalog { epoch } => epoch.encode(w),
            Request::QuerySeries(query) => query.encode(w),
            Request::Subscribe(selection) => selection.encode(w),
            Request::Unsubscribe { sub_id } => sub_id.encode(w),
            Request::Cancel { req_id } => req_id.encode(w),
            Request::Annotate(annotation) => annotation.encode(w),
            Request::Mark(mark) => mark.encode(w),
            Request::Advice { at } => at.encode(w),
            Request::Compare(c) => c.encode(w),
            Request::Timeline(t) | Request::TimelineNotRead(t) => t.encode(w),
            Request::Explain { at } => at.encode(w),
            Request::QuerySeriesMeans(query)
            | Request::QuerySeriesCoverage(query)
            | Request::QuerySeriesNotRead(query)
            | Request::QuerySeriesCoverageNotRead(query) => query.encode(w),
            Request::Sessions(s) => s.encode(w),
            Request::SetRetention { choice } => choice.encode(w),
            Request::SetRecording { on } => on.encode(w),
            Request::QueryRecords(q) => q.encode(w),
        }
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tag = r.u8()?;
        let req_id = u64::decode(r)?;
        let request = match tag {
            TAG_HELLO => Request::Hello(Hello::decode(r)?),
            TAG_STATUS => Request::Status,
            TAG_DIAGNOSTICS => Request::Diagnostics {
                quick_check: bool::decode(r)?,
            },
            TAG_CATALOG => Request::Catalog {
                epoch: u64::decode(r)?,
            },
            TAG_INVENTORY => Request::Inventory,
            TAG_QUERY_SERIES => Request::QuerySeries(SeriesQuery::decode(r)?),
            TAG_SUBSCRIBE => Request::Subscribe(SeriesSelection::decode(r)?),
            TAG_UNSUBSCRIBE => Request::Unsubscribe {
                sub_id: u64::decode(r)?,
            },
            TAG_CANCEL => Request::Cancel {
                req_id: u64::decode(r)?,
            },
            TAG_ANNOTATE => Request::Annotate(Annotation::decode(r)?),
            TAG_MARK => Request::Mark(Mark::decode(r)?),
            TAG_ADVICE => Request::Advice {
                at: Option::<Timestamp>::decode(r)?,
            },
            TAG_COMPARE => Request::Compare(crate::advice::CompareRequest::decode(r)?),
            TAG_PROCESSES => Request::Processes,
            TAG_TIMELINE => Request::Timeline(crate::timeline::TimelineRequest::decode(r)?),
            TAG_EXPLAIN => Request::Explain {
                at: Timestamp::decode(r)?,
            },
            TAG_HEALTH => Request::Health,
            TAG_QUERY_SERIES_MEANS => Request::QuerySeriesMeans(SeriesQuery::decode(r)?),
            TAG_SESSIONS => Request::Sessions(crate::sessions::SessionsRequest::decode(r)?),
            TAG_ADVICE_STATUS => Request::AdviceStatus,
            TAG_QUERY_SERIES_COVERAGE => Request::QuerySeriesCoverage(SeriesQuery::decode(r)?),
            TAG_SETTINGS => Request::Settings,
            TAG_HISTORY_SPAN => Request::HistorySpan,
            TAG_SET_RETENTION => Request::SetRetention {
                choice: perfy_model::retention::Choice::decode(r)?,
            },
            TAG_SET_RECORDING => Request::SetRecording {
                on: bool::decode(r)?,
            },
            TAG_QUERY_RECORDS => Request::QueryRecords(crate::records::RecordsQuery::decode(r)?),
            TAG_TIMELINE_NOT_READ => {
                Request::TimelineNotRead(crate::timeline::TimelineRequest::decode(r)?)
            }
            TAG_QUERY_SERIES_NOT_READ => Request::QuerySeriesNotRead(SeriesQuery::decode(r)?),
            TAG_QUERY_SERIES_COVERAGE_NOT_READ => {
                Request::QuerySeriesCoverageNotRead(SeriesQuery::decode(r)?)
            }
            other => {
                return Err(DecodeError::UnknownTag {
                    what: "request tag",
                    tag: u64::from(other),
                });
            }
        };
        Ok(ClientMessage { req_id, request })
    }
}

impl ClientMessage {
    /// Encodes the payload (without the frame prefix); refuses more than 64 KiB.
    pub fn to_payload(&self) -> Result<Vec<u8>, EncodeError> {
        let bytes = to_bytes(self)?;
        if bytes.len() > MAX_REQUEST_PAYLOAD {
            return Err(EncodeError::TooLarge {
                what: "request",
                max: MAX_REQUEST_PAYLOAD as u64,
            });
        }
        Ok(bytes)
    }

    /// Decodes one payload (without the frame prefix); refuses more than 64 KiB and trailing bytes.
    pub fn from_payload(payload: &[u8]) -> Result<ClientMessage, DecodeError> {
        if payload.len() > MAX_REQUEST_PAYLOAD {
            return Err(DecodeError::TooLarge {
                what: "request",
                max: MAX_REQUEST_PAYLOAD as u64,
            });
        }
        from_bytes(payload)
    }

    /// Encodes a complete frame (prefix and payload).
    pub fn to_frame(&self) -> Result<Vec<u8>, EncodeError> {
        frame(&self.to_payload()?, MAX_REQUEST_PAYLOAD)
    }

    /// Decodes a buffer holding exactly one frame.
    pub fn from_frame(bytes: &[u8]) -> Result<ClientMessage, DecodeError> {
        ClientMessage::from_payload(unframe(bytes, MAX_REQUEST_PAYLOAD)?)
    }
}

/// The status of one data source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceEntry {
    pub source: SourceName,
    pub status: SourceStatus,
}

wire_struct!(SourceEntry {
    source: plain,
    status: plain,
});

/// Reply to `Status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusReply {
    pub state: ServiceState,
    /// `config.toml` was rejected (`ConfigError`): at start the compiled defaults are in use; after a rejected
    /// reload the previous (last good) configuration stays in use.
    pub config_error: bool,
    /// The active console session has no agent connection (`NoAgentInSession`).
    pub no_agent_in_session: bool,
    pub sources: Vec<SourceEntry>,
}

wire_struct!(StatusReply {
    state: plain,
    config_error: plain,
    no_agent_in_session: plain,
    sources: (list "sources", MAX_SOURCES),
});

/// Result of SQLite `quick_check`: tag 1 not run, 2 ok, 3 failed with a detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickCheck {
    NotRun,
    Ok,
    Failed { detail: String },
}

impl Wire for QuickCheck {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        match self {
            QuickCheck::NotRun => w.u8(1),
            QuickCheck::Ok => w.u8(2),
            QuickCheck::Failed { detail } => {
                w.u8(3);
                encode_text(w, detail, "quick_check detail", MAX_DETAIL)?;
            }
        }
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match r.u8()? {
            1 => Ok(QuickCheck::NotRun),
            2 => Ok(QuickCheck::Ok),
            3 => Ok(QuickCheck::Failed {
                detail: decode_text(r, "quick_check detail", MAX_DETAIL)?,
            }),
            other => Err(DecodeError::UnknownTag {
                what: "quick_check result",
                tag: u64::from(other),
            }),
        }
    }
}

/// Status and cost of one provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderDiag {
    pub source: SourceName,
    pub status: SourceStatus,
    /// Samples taken since the service started.
    pub samples: u64,
    /// CPU time spent sampling since the service started, in µs.
    pub cpu_time_us: u64,
}

wire_struct!(ProviderDiag {
    source: plain,
    status: plain,
    samples: plain,
    cpu_time_us: plain,
});

/// Reply to `Diagnostics`.
#[derive(Debug, Clone, PartialEq)]
pub struct DiagnosticsReply {
    pub proto_version: u32,
    pub build_id: BuildId,
    /// Time since the service started, in µs.
    pub uptime_us: u64,
    /// Time of the last committed stage, if any.
    pub last_stage_commit: Option<Timestamp>,
    pub db_bytes: u64,
    pub wal_bytes: u64,
    pub quick_check: QuickCheck,
    pub providers: Vec<ProviderDiag>,
    /// Self-cost of the collector process: CPU time (µs), working set and private bytes.
    pub process_cpu_time_us: u64,
    pub working_set_bytes: u64,
    pub private_bytes: u64,
    /// Storage efficiency: samples stored and the bytes they take on disk.
    pub stored_samples: u64,
    pub stored_sample_bytes: u64,
}

wire_struct!(DiagnosticsReply {
    proto_version: plain,
    build_id: plain,
    uptime_us: plain,
    last_stage_commit: plain,
    db_bytes: plain,
    wal_bytes: plain,
    quick_check: plain,
    providers: (list "providers", MAX_SOURCES),
    process_cpu_time_us: plain,
    working_set_bytes: plain,
    private_bytes: plain,
    stored_samples: plain,
    stored_sample_bytes: plain,
});

/// One entry of the series catalogue.
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogEntry {
    pub id: SeriesId,
    pub desc: SeriesDesc,
}

wire_struct!(CatalogEntry {
    id: plain,
    desc: plain,
});

/// Reply to `Catalog`: tag 1 = unchanged (the client's epoch is current), tag 2 = the full catalogue,
/// with series ids strictly increasing.
#[derive(Debug, Clone, PartialEq)]
pub enum CatalogReply {
    Unchanged {
        epoch: u64,
    },
    Full {
        epoch: u64,
        series: Vec<CatalogEntry>,
    },
}

impl Wire for CatalogReply {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        match self {
            CatalogReply::Unchanged { epoch } => {
                w.u8(1);
                epoch.encode(w)
            }
            CatalogReply::Full { epoch, series } => {
                if !series.is_sorted_by(|a, b| a.id < b.id) {
                    return Err(EncodeError::Invalid(
                        "catalogue ids not strictly increasing",
                    ));
                }
                w.u8(2);
                epoch.encode(w)?;
                encode_list(w, series, "catalogue entries", MAX_CATALOG_SERIES)
            }
        }
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match r.u8()? {
            1 => Ok(CatalogReply::Unchanged {
                epoch: u64::decode(r)?,
            }),
            2 => {
                let epoch = u64::decode(r)?;
                let series: Vec<CatalogEntry> =
                    decode_list(r, "catalogue entries", MAX_CATALOG_SERIES)?;
                if !series.is_sorted_by(|a, b| a.id < b.id) {
                    return Err(DecodeError::Invalid(
                        "catalogue ids not strictly increasing",
                    ));
                }
                Ok(CatalogReply::Full { epoch, series })
            }
            other => Err(DecodeError::UnknownTag {
                what: "catalogue reply",
                tag: u64::from(other),
            }),
        }
    }
}

/// One inventory fact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventoryItem {
    pub key: InventoryKey,
    pub value: String,
}

wire_struct!(InventoryItem {
    key: plain,
    value: (text "inventory value", MAX_INVENTORY_VALUE),
});

/// The latest inventory snapshot as a flat list of key/value facts (structure fixed with the inventory
/// providers, M2b and M7a).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventorySnapshot {
    pub taken_at: Timestamp,
    pub items: Vec<InventoryItem>,
}

wire_struct!(InventorySnapshot {
    taken_at: plain,
    items: (list "inventory items", MAX_INVENTORY_ITEMS),
});

/// One pixel column of an M4 envelope: first, min, max and last value of the column (f32, finite).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Column {
    /// Column index, below the query's `px`.
    pub index: u16,
    pub first: f32,
    pub min: f32,
    pub max: f32,
    pub last: f32,
}

wire_struct!(Column {
    index: plain,
    first: plain,
    min: plain,
    max: plain,
    last: plain,
});

/// A time range without data, with `from < to`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gap {
    pub from: Timestamp,
    pub to: Timestamp,
    pub reason: GapReason,
}

impl Wire for Gap {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if self.from >= self.to {
            return Err(EncodeError::Invalid("gap does not end after it starts"));
        }
        self.from.encode(w)?;
        self.to.encode(w)?;
        self.reason.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let from = Timestamp::decode(r)?;
        let to = Timestamp::decode(r)?;
        let reason = GapReason::decode(r)?;
        if from >= to {
            return Err(DecodeError::Invalid("gap does not end after it starts"));
        }
        Ok(Gap { from, to, reason })
    }
}

/// The envelope of one series: the columns that have data (indexes strictly increasing and below
/// [`MAX_QUERY_PX`]) and the gaps.
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesEnvelope {
    pub id: SeriesId,
    pub columns: Vec<Column>,
    pub gaps: Vec<Gap>,
}

fn columns_valid(columns: &[Column]) -> bool {
    columns.is_sorted_by(|a, b| a.index < b.index)
        && columns.last().is_none_or(|c| c.index < MAX_QUERY_PX)
}

impl Wire for SeriesEnvelope {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if !columns_valid(&self.columns) {
            return Err(EncodeError::Invalid(
                "column indexes not strictly increasing below 8192",
            ));
        }
        self.id.encode(w)?;
        encode_list(w, &self.columns, "columns", usize::from(MAX_QUERY_PX))?;
        encode_list(w, &self.gaps, "gaps", MAX_GAPS)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let id = SeriesId::decode(r)?;
        let columns: Vec<Column> = decode_list(r, "columns", usize::from(MAX_QUERY_PX))?;
        if !columns_valid(&columns) {
            return Err(DecodeError::Invalid(
                "column indexes not strictly increasing below 8192",
            ));
        }
        let gaps = decode_list(r, "gaps", MAX_GAPS)?;
        Ok(SeriesEnvelope { id, columns, gaps })
    }
}

/// Reply to `QuerySeries`: the tier used and one envelope per requested series, in request order.
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesData {
    pub tier: Tier,
    pub series: Vec<SeriesEnvelope>,
}

wire_struct!(SeriesData {
    tier: plain,
    series: (list "series envelopes", MAX_QUERY_IDS),
});

/// The bytes a list encodes to: its count as a varint, then its elements of `len` bytes each.
fn list_len<T>(items: &[T], len: impl Fn(&T) -> usize) -> usize {
    items
        .iter()
        .map(len)
        .fold(varint_len(items.len() as u64), usize::saturating_add)
}

/// The bytes a [`Column`] encodes to: the index as a varint, then first, min, max and last as four f32.
fn column_len(c: &Column) -> usize {
    varint_len(u64::from(c.index)).saturating_add(16)
}

/// The bytes a [`Gap`] encodes to: two timestamps as zigzag varints, then the reason's byte.
fn gap_len(g: &Gap) -> usize {
    varint_len(zigzag(g.from.micros()))
        .saturating_add(varint_len(zigzag(g.to.micros())))
        .saturating_add(1)
}

/// The bytes a reply of envelopes encodes to: the tier's byte, then the list of envelopes of `len` bytes each.
fn envelopes_len<T>(series: &[T], len: impl Fn(&T) -> usize) -> usize {
    list_len(series, len).saturating_add(1)
}

impl SeriesEnvelope {
    /// The bytes this envelope encodes to, when it encodes (item 539: the reply's buffer is allocated at this size).
    pub fn encoded_len(&self) -> usize {
        varint_len(u64::from(self.id.0))
            .saturating_add(list_len(&self.columns, column_len))
            .saturating_add(list_len(&self.gaps, gap_len))
    }
}

impl SeriesData {
    /// The bytes this reply encodes to, when it encodes: the tier's byte, the envelope count and the envelopes.
    pub fn encoded_len(&self) -> usize {
        envelopes_len(&self.series, SeriesEnvelope::encoded_len)
    }
}

/// A pixel column with the mean of its samples (v3, UIR-D16 option (i)): `min <= mean <= max`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeanColumn {
    pub column: Column,
    pub mean: f32,
}

fn mean_valid(c: &MeanColumn) -> bool {
    c.column.min <= c.mean && c.mean <= c.column.max
}

impl Wire for MeanColumn {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if !mean_valid(self) {
            return Err(EncodeError::Invalid(
                "a column mean lies outside its extremes",
            ));
        }
        self.column.encode(w)?;
        self.mean.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let c = MeanColumn {
            column: Column::decode(r)?,
            mean: f32::decode(r)?,
        };
        if !mean_valid(&c) {
            return Err(DecodeError::Invalid(
                "a column mean lies outside its extremes",
            ));
        }
        Ok(c)
    }
}

/// [`SeriesEnvelope`] with the column means (v3).
#[derive(Debug, Clone, PartialEq)]
pub struct MeanEnvelope {
    pub id: SeriesId,
    pub columns: Vec<MeanColumn>,
    pub gaps: Vec<Gap>,
}

fn mean_columns_valid(columns: &[MeanColumn]) -> bool {
    columns.is_sorted_by(|a, b| a.column.index < b.column.index)
        && columns.last().is_none_or(|c| c.column.index < MAX_QUERY_PX)
}

impl Wire for MeanEnvelope {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if !mean_columns_valid(&self.columns) {
            return Err(EncodeError::Invalid(
                "column indexes not strictly increasing below 8192",
            ));
        }
        self.id.encode(w)?;
        encode_list(w, &self.columns, "columns", usize::from(MAX_QUERY_PX))?;
        encode_list(w, &self.gaps, "gaps", MAX_GAPS)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let id = SeriesId::decode(r)?;
        let columns: Vec<MeanColumn> = decode_list(r, "columns", usize::from(MAX_QUERY_PX))?;
        if !mean_columns_valid(&columns) {
            return Err(DecodeError::Invalid(
                "column indexes not strictly increasing below 8192",
            ));
        }
        let gaps = decode_list(r, "gaps", MAX_GAPS)?;
        Ok(MeanEnvelope { id, columns, gaps })
    }
}

/// Reply to `QuerySeriesMeans` (v3): [`SeriesData`] with the mean of every column.
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesMeans {
    pub tier: Tier,
    pub series: Vec<MeanEnvelope>,
}

wire_struct!(SeriesMeans {
    tier: plain,
    series: (list "series envelopes", MAX_QUERY_IDS),
});

impl MeanEnvelope {
    /// The bytes this envelope encodes to, when it encodes ([`SeriesEnvelope::encoded_len`] with a mean, an f32,
    /// per column).
    pub fn encoded_len(&self) -> usize {
        varint_len(u64::from(self.id.0))
            .saturating_add(list_len(&self.columns, |c| {
                column_len(&c.column).saturating_add(4)
            }))
            .saturating_add(list_len(&self.gaps, gap_len))
    }
}

impl SeriesMeans {
    /// The bytes this reply encodes to, when it encodes ([`SeriesData::encoded_len`]).
    pub fn encoded_len(&self) -> usize {
        envelopes_len(&self.series, MeanEnvelope::encoded_len)
    }

    /// The envelopes as [`SeriesData`], and the means of each series' columns in the same order.
    pub fn split(self) -> (SeriesData, Vec<Vec<f32>>) {
        let mut means = Vec::with_capacity(self.series.len());
        let series = self
            .series
            .into_iter()
            .map(|e| {
                means.push(e.columns.iter().map(|c| c.mean).collect());
                SeriesEnvelope {
                    id: e.id,
                    columns: e.columns.into_iter().map(|c| c.column).collect(),
                    gaps: e.gaps,
                }
            })
            .collect();
        (
            SeriesData {
                tier: self.tier,
                series,
            },
            means,
        )
    }
}

/// The longest sampling period a [`CountEnvelope`] states, µs (an hour, as a process interval).
pub const MAX_PERIOD_US: u64 = 3_600_000_000;

/// A [`MeanColumn`] with the number of samples it holds (v6, POWER-COVERAGE): at least one; with the envelope's
/// sampling period it gives the time the column's data covers, which a partly filled rollup bucket does not show as
/// a gap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CountColumn {
    pub mean: MeanColumn,
    pub samples: u32,
}

impl Wire for CountColumn {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if self.samples == 0 {
            return Err(EncodeError::Invalid("a column without samples"));
        }
        self.mean.encode(w)?;
        self.samples.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let c = CountColumn {
            mean: MeanColumn::decode(r)?,
            samples: u32::decode(r)?,
        };
        if c.samples == 0 {
            return Err(DecodeError::Invalid("a column without samples"));
        }
        Ok(c)
    }
}

/// [`MeanEnvelope`] with the series' sampling period (1 µs to [`MAX_PERIOD_US`]) and each column's sample count (v6).
#[derive(Debug, Clone, PartialEq)]
pub struct CountEnvelope {
    pub id: SeriesId,
    pub period_us: u64,
    pub columns: Vec<CountColumn>,
    pub gaps: Vec<Gap>,
}

fn count_columns_valid(columns: &[CountColumn]) -> bool {
    columns.is_sorted_by(|a, b| a.mean.column.index < b.mean.column.index)
        && columns
            .last()
            .is_none_or(|c| c.mean.column.index < MAX_QUERY_PX)
}

impl Wire for CountEnvelope {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if !count_columns_valid(&self.columns) {
            return Err(EncodeError::Invalid(
                "column indexes not strictly increasing below 8192",
            ));
        }
        if !(1..=MAX_PERIOD_US).contains(&self.period_us) {
            return Err(EncodeError::Invalid(
                "sampling period not within 1 µs to 1 h",
            ));
        }
        self.id.encode(w)?;
        self.period_us.encode(w)?;
        encode_list(w, &self.columns, "columns", usize::from(MAX_QUERY_PX))?;
        encode_list(w, &self.gaps, "gaps", MAX_GAPS)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let id = SeriesId::decode(r)?;
        let period_us = u64::decode(r)?;
        if !(1..=MAX_PERIOD_US).contains(&period_us) {
            return Err(DecodeError::Invalid(
                "sampling period not within 1 µs to 1 h",
            ));
        }
        let columns: Vec<CountColumn> = decode_list(r, "columns", usize::from(MAX_QUERY_PX))?;
        if !count_columns_valid(&columns) {
            return Err(DecodeError::Invalid(
                "column indexes not strictly increasing below 8192",
            ));
        }
        let gaps = decode_list(r, "gaps", MAX_GAPS)?;
        Ok(CountEnvelope {
            id,
            period_us,
            columns,
            gaps,
        })
    }
}

/// Reply to `QuerySeriesCoverage` (v6, POWER-COVERAGE): [`SeriesMeans`] with each series' sampling period and each
/// column's sample count.
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesCoverage {
    pub tier: Tier,
    pub series: Vec<CountEnvelope>,
}

wire_struct!(SeriesCoverage {
    tier: plain,
    series: (list "series envelopes", MAX_QUERY_IDS),
});

/// The sample counts of one series' columns, in column order, and its sampling period, µs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SampleCounts {
    pub period_us: u64,
    pub samples: Vec<u32>,
}

impl CountEnvelope {
    /// The bytes this envelope encodes to, when it encodes ([`MeanEnvelope::encoded_len`] with the period and each
    /// column's sample count as varints).
    pub fn encoded_len(&self) -> usize {
        varint_len(u64::from(self.id.0))
            .saturating_add(varint_len(self.period_us))
            .saturating_add(list_len(&self.columns, |c| {
                column_len(&c.mean.column)
                    .saturating_add(4)
                    .saturating_add(varint_len(u64::from(c.samples)))
            }))
            .saturating_add(list_len(&self.gaps, gap_len))
    }
}

impl SeriesCoverage {
    /// The bytes this reply encodes to, when it encodes ([`SeriesData::encoded_len`]).
    pub fn encoded_len(&self) -> usize {
        envelopes_len(&self.series, CountEnvelope::encoded_len)
    }

    /// The reply without the counts: what `QuerySeriesMeans` answers for the same query.
    pub fn into_means(self) -> SeriesMeans {
        SeriesMeans {
            tier: self.tier,
            series: self
                .series
                .into_iter()
                .map(|e| MeanEnvelope {
                    id: e.id,
                    columns: e.columns.into_iter().map(|c| c.mean).collect(),
                    gaps: e.gaps,
                })
                .collect(),
        }
    }

    /// The envelopes as [`SeriesData`], the means of each series' columns and their sample counts, in the same order.
    pub fn split(self) -> (SeriesData, Vec<Vec<f32>>, Vec<SampleCounts>) {
        let counts = self
            .series
            .iter()
            .map(|e| SampleCounts {
                period_us: e.period_us,
                samples: e.columns.iter().map(|c| c.samples).collect(),
            })
            .collect();
        let (data, means) = self.into_means().split();
        (data, means, counts)
    }
}

/// Not-read spans of one series in a `SeriesDataNotRead` or `SeriesCoverageNotRead` reply at most (protocol 11, item
/// 585): as many as a `TimelineNotRead` reply holds ([`crate::timeline::MAX_NOT_READ`]). At 64 series, 16,384 spans of
/// at most 21 bytes each: about 344 KB, which a reply at every other cap leaves room for in the 16 MiB frame.
pub const MAX_SERIES_NOT_READ: usize = 256;

/// The spans of one series' range whose stored data were not read (protocol 11, item 585): a stored block of the series
/// that does not decode, or a raw block moved to quarantine within the part of the range the query read from raw data.
/// Its envelope has a gap there, of the cause the store gives it, although data were stored. In time order without
/// overlap, within the reply's range; the newest [`MAX_SERIES_NOT_READ`], `left_out` counting the rest (above 0 only
/// with a full list).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SeriesNotRead {
    pub spans: Vec<crate::timeline::NotReadSpan>,
    pub left_out: u32,
}

impl Wire for SeriesNotRead {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        encode_list(w, &self.spans, "not-read spans", MAX_SERIES_NOT_READ)?;
        self.left_out.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(SeriesNotRead {
            spans: decode_list(r, "not-read spans", MAX_SERIES_NOT_READ)?,
            left_out: u32::decode(r)?,
        })
    }
}

/// The not-read part of a chart reply (protocol 11, item 585): the query's range and the spans of each envelope, one
/// entry per envelope in the reply's order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChartNotRead {
    pub from: Timestamp,
    pub to: Timestamp,
    pub series: Vec<SeriesNotRead>,
}

impl ChartNotRead {
    /// No span for any of `envelopes` envelopes over `[from, to)`: what a source that cannot tell them gives.
    pub fn none(from: Timestamp, to: Timestamp, envelopes: usize) -> ChartNotRead {
        ChartNotRead {
            from,
            to,
            series: vec![SeriesNotRead::default(); envelopes],
        }
    }

    /// Checks the spans against the range and the reply's `envelopes` envelopes.
    fn valid(&self, envelopes: usize) -> Result<(), &'static str> {
        if self.from >= self.to {
            return Err("the not-read range does not end after it starts");
        }
        if self.series.len() != envelopes {
            return Err("not-read spans are not given once for each series envelope");
        }
        for s in &self.series {
            if s.spans.iter().any(|x| x.from < self.from || x.to > self.to) {
                return Err("a not-read span lies outside the range");
            }
            if !s.spans.is_sorted_by(|a, b| a.to <= b.from) {
                return Err("not-read spans overlap or are out of order");
            }
            if s.left_out > 0 && s.spans.len() < MAX_SERIES_NOT_READ {
                return Err("not-read spans are left out of a list that is not full");
            }
        }
        Ok(())
    }

    fn encode(&self, w: &mut Writer, envelopes: usize) -> Result<(), EncodeError> {
        self.valid(envelopes).map_err(EncodeError::Invalid)?;
        self.from.encode(w)?;
        self.to.encode(w)?;
        encode_list(w, &self.series, "not-read series", MAX_QUERY_IDS)
    }

    fn decode(r: &mut Reader<'_>, envelopes: usize) -> Result<Self, DecodeError> {
        let n = ChartNotRead {
            from: Timestamp::decode(r)?,
            to: Timestamp::decode(r)?,
            series: decode_list(r, "not-read series", MAX_QUERY_IDS)?,
        };
        n.valid(envelopes).map_err(DecodeError::Invalid)?;
        Ok(n)
    }

    /// The bytes this part encodes to: the two times as zigzag varints, then the list of each series' spans (two
    /// times and the cause's byte each) and count left out.
    pub fn encoded_len(&self) -> usize {
        varint_len(zigzag(self.from.micros()))
            .saturating_add(varint_len(zigzag(self.to.micros())))
            .saturating_add(list_len(&self.series, |s| {
                list_len(&s.spans, |x| {
                    varint_len(zigzag(x.from.micros()))
                        .saturating_add(varint_len(zigzag(x.to.micros())))
                        .saturating_add(1)
                })
                .saturating_add(varint_len(u64::from(s.left_out)))
            }))
    }
}

/// The reply to `QuerySeriesNotRead` (protocol 11, item 585): the `QuerySeries` reply byte for byte, then the
/// not-read part ([`ChartNotRead`]).
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesDataNotRead {
    pub data: SeriesData,
    pub not_read: ChartNotRead,
}

impl Wire for SeriesDataNotRead {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        self.not_read
            .valid(self.data.series.len())
            .map_err(EncodeError::Invalid)?;
        self.data.encode(w)?;
        self.not_read.encode(w, self.data.series.len())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let data = SeriesData::decode(r)?;
        let not_read = ChartNotRead::decode(r, data.series.len())?;
        Ok(SeriesDataNotRead { data, not_read })
    }
}

impl SeriesDataNotRead {
    /// The bytes this reply encodes to, when it encodes ([`SeriesData::encoded_len`] and
    /// [`ChartNotRead::encoded_len`]).
    pub fn encoded_len(&self) -> usize {
        self.data
            .encoded_len()
            .saturating_add(self.not_read.encoded_len())
    }
}

/// The reply to `QuerySeriesCoverageNotRead` (protocol 11, item 585): the `QuerySeriesCoverage` reply byte for byte,
/// then the not-read part ([`ChartNotRead`]).
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesCoverageNotRead {
    pub data: SeriesCoverage,
    pub not_read: ChartNotRead,
}

impl Wire for SeriesCoverageNotRead {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        self.not_read
            .valid(self.data.series.len())
            .map_err(EncodeError::Invalid)?;
        self.data.encode(w)?;
        self.not_read.encode(w, self.data.series.len())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let data = SeriesCoverage::decode(r)?;
        let not_read = ChartNotRead::decode(r, data.series.len())?;
        Ok(SeriesCoverageNotRead { data, not_read })
    }
}

impl SeriesCoverageNotRead {
    /// The bytes this reply encodes to, when it encodes ([`SeriesCoverage::encoded_len`] and
    /// [`ChartNotRead::encoded_len`]).
    pub fn encoded_len(&self) -> usize {
        self.data
            .encoded_len()
            .saturating_add(self.not_read.encoded_len())
    }
}

/// A reply to one request.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    HelloAck(HelloAck),
    Status(StatusReply),
    Diagnostics(DiagnosticsReply),
    Catalog(CatalogReply),
    /// `None` until the first snapshot is taken.
    Inventory(Option<InventorySnapshot>),
    SeriesData(SeriesData),
    /// Reply to `Subscribe`: the id that tags the pushes.
    Subscribed {
        sub_id: u64,
    },
    /// Reply to `Unsubscribe`, `Cancel`, `Annotate` and `Mark`.
    Ack,
    /// v2.
    Advice(Box<crate::advice::AdviceReply>),
    /// v2.
    Compare(Box<crate::advice::CompareReply>),
    /// v3: the process rows of the latest tick; `None` until two ticks of the process group were seen.
    Processes(Option<Box<crate::processes::ProcessSnapshot>>),
    /// v3.
    Timeline(Box<crate::timeline::TimelineReply>),
    /// v3.
    Explain(Box<crate::timeline::ExplainReply>),
    /// v3.
    Health(crate::health::HealthReply),
    /// v3: reply to `QuerySeriesMeans`.
    SeriesMeans(SeriesMeans),
    /// v4.
    Sessions(Box<crate::sessions::SessionsReply>),
    /// v5.
    AdviceStatus(Box<crate::advice::AdviceStatusReply>),
    /// v6: reply to `QuerySeriesCoverage`.
    SeriesCoverage(SeriesCoverage),
    /// v7: reply to `Settings`, `SetRetention` and `SetRecording` (the state after the change).
    Settings(Box<crate::settings::SettingsReply>),
    /// v8: reply to `HistorySpan`.
    HistorySpan(crate::settings::HistorySpan),
    /// v9: reply to `QueryRecords`.
    Records(crate::records::Records),
    /// v10: reply to `TimelineNotRead`.
    TimelineNotRead(Box<crate::timeline::TimelineNotRead>),
    /// v11: reply to `QuerySeriesNotRead`.
    SeriesDataNotRead(Box<SeriesDataNotRead>),
    /// v11: reply to `QuerySeriesCoverageNotRead`.
    SeriesCoverageNotRead(Box<SeriesCoverageNotRead>),
}

/// A subscription push.
#[derive(Debug, Clone, PartialEq)]
pub enum Push {
    /// Live samples of one group for one tick (only the subscribed series).
    Frame(GroupFrame),
    /// The subscriber's queue overflowed: `dropped` frames were discarded.
    Lagged { dropped: u64 },
}

/// An error, answering the request `req_id` when there is one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorReply {
    pub req_id: Option<u64>,
    pub code: ErrorCode,
    /// At most 256 bytes; clients pass it through the `sanitize` module before display.
    pub detail: String,
}

wire_struct!(ErrorReply {
    req_id: plain,
    code: plain,
    detail: (text "error detail", MAX_DETAIL),
});

/// The end of the detail of a refusal that clears by itself (the query pool is full, the caller's store queries or
/// its Explain are still running): the client asks again later instead of reporting an error (H3-03). The bytes on
/// the wire are unchanged; the constant names the contract between the service and the window.
pub const RETRY_LATER: &str = "retry later";

/// The detail of the `Advice` refusal while the service prepares its first result (ADVICE-BG): it ends with
/// [`RETRY_LATER`], so older clients take it as a busy service; this build's window shows "Advice is being
/// prepared". The bytes on the wire are unchanged.
pub const ADVICE_PREPARING: &str = "the advice is being prepared; retry later";

impl ErrorReply {
    /// Whether this answer to an `Advice` request says the service prepares its first result.
    pub fn is_preparing(&self) -> bool {
        self.req_id.is_some()
            && self.code == ErrorCode::Unavailable
            && self.detail == ADVICE_PREPARING
    }

    /// Whether this answer to a request says the service is busy rather than failing: the query timed out on the
    /// service, or an `Unavailable` or `QuotaExceeded` refusal ends with [`RETRY_LATER`]. An error without a request
    /// (the service closing the pipe) never is.
    pub fn is_busy(&self) -> bool {
        self.req_id.is_some()
            && (self.code == ErrorCode::Timeout
                || (matches!(self.code, ErrorCode::Unavailable | ErrorCode::QuotaExceeded)
                    && self.detail.ends_with(RETRY_LATER)))
    }
}

/// A server-to-client message.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerMessage {
    Reply { req_id: u64, reply: Reply },
    Push { sub_id: u64, push: Push },
    Error(ErrorReply),
}

impl Wire for ServerMessage {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        match self {
            ServerMessage::Reply { req_id, reply } => {
                let tag = match reply {
                    Reply::HelloAck(_) => TAG_HELLO_ACK,
                    Reply::Status(_) => TAG_STATUS_REPLY,
                    Reply::Diagnostics(_) => TAG_DIAGNOSTICS_REPLY,
                    Reply::Catalog(_) => TAG_CATALOG_REPLY,
                    Reply::Inventory(_) => TAG_INVENTORY_REPLY,
                    Reply::SeriesData(_) => TAG_SERIES_DATA,
                    Reply::Subscribed { .. } => TAG_SUBSCRIBED,
                    Reply::Ack => TAG_ACK,
                    Reply::Advice(_) => TAG_ADVICE_REPLY,
                    Reply::Compare(_) => TAG_COMPARE_REPLY,
                    Reply::Processes(_) => TAG_PROCESSES_REPLY,
                    Reply::Timeline(_) => TAG_TIMELINE_REPLY,
                    Reply::Explain(_) => TAG_EXPLAIN_REPLY,
                    Reply::Health(_) => TAG_HEALTH_REPLY,
                    Reply::SeriesMeans(_) => TAG_SERIES_MEANS,
                    Reply::Sessions(_) => TAG_SESSIONS_REPLY,
                    Reply::AdviceStatus(_) => TAG_ADVICE_STATUS_REPLY,
                    Reply::SeriesCoverage(_) => TAG_SERIES_COVERAGE,
                    Reply::Settings(_) => TAG_SETTINGS_REPLY,
                    Reply::HistorySpan(_) => TAG_HISTORY_SPAN_REPLY,
                    Reply::Records(_) => TAG_RECORDS_REPLY,
                    Reply::TimelineNotRead(_) => TAG_TIMELINE_NOT_READ_REPLY,
                    Reply::SeriesDataNotRead(_) => TAG_SERIES_DATA_NOT_READ,
                    Reply::SeriesCoverageNotRead(_) => TAG_SERIES_COVERAGE_NOT_READ,
                };
                w.u8(tag);
                req_id.encode(w)?;
                match reply {
                    Reply::HelloAck(ack) => ack.encode(w),
                    Reply::Status(status) => status.encode(w),
                    Reply::Diagnostics(diag) => diag.encode(w),
                    Reply::Catalog(catalog) => catalog.encode(w),
                    Reply::Inventory(snapshot) => snapshot.encode(w),
                    Reply::SeriesData(data) => data.encode(w),
                    Reply::Subscribed { sub_id } => sub_id.encode(w),
                    Reply::Ack => Ok(()),
                    Reply::Advice(a) => a.encode(w),
                    Reply::Compare(c) => c.encode(w),
                    Reply::Processes(p) => p.encode(w),
                    Reply::Timeline(t) => t.encode(w),
                    Reply::Explain(e) => e.encode(w),
                    Reply::Health(h) => h.encode(w),
                    Reply::SeriesMeans(m) => m.encode(w),
                    Reply::Sessions(s) => s.encode(w),
                    Reply::AdviceStatus(s) => s.encode(w),
                    Reply::SeriesCoverage(c) => c.encode(w),
                    Reply::Settings(s) => s.encode(w),
                    Reply::HistorySpan(s) => s.encode(w),
                    Reply::Records(r) => r.encode(w),
                    Reply::TimelineNotRead(t) => t.encode(w),
                    Reply::SeriesDataNotRead(d) => d.encode(w),
                    Reply::SeriesCoverageNotRead(c) => c.encode(w),
                }
            }
            ServerMessage::Push { sub_id, push } => {
                match push {
                    Push::Frame(_) => w.u8(TAG_LIVE_FRAME),
                    Push::Lagged { .. } => w.u8(TAG_LAGGED),
                }
                sub_id.encode(w)?;
                match push {
                    Push::Frame(frame) => frame.encode(w),
                    Push::Lagged { dropped } => dropped.encode(w),
                }
            }
            ServerMessage::Error(error) => {
                w.u8(TAG_ERROR);
                error.encode(w)
            }
        }
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tag = r.u8()?;
        let reply = |reply: Reply, req_id: u64| ServerMessage::Reply { req_id, reply };
        let push = |push: Push, sub_id: u64| ServerMessage::Push { sub_id, push };
        Ok(match tag {
            TAG_HELLO_ACK => {
                let id = u64::decode(r)?;
                reply(Reply::HelloAck(HelloAck::decode(r)?), id)
            }
            TAG_STATUS_REPLY => {
                let id = u64::decode(r)?;
                reply(Reply::Status(StatusReply::decode(r)?), id)
            }
            TAG_DIAGNOSTICS_REPLY => {
                let id = u64::decode(r)?;
                reply(Reply::Diagnostics(DiagnosticsReply::decode(r)?), id)
            }
            TAG_CATALOG_REPLY => {
                let id = u64::decode(r)?;
                reply(Reply::Catalog(CatalogReply::decode(r)?), id)
            }
            TAG_INVENTORY_REPLY => {
                let id = u64::decode(r)?;
                reply(Reply::Inventory(Option::decode(r)?), id)
            }
            TAG_SERIES_DATA => {
                let id = u64::decode(r)?;
                reply(Reply::SeriesData(SeriesData::decode(r)?), id)
            }
            TAG_SUBSCRIBED => {
                let id = u64::decode(r)?;
                reply(
                    Reply::Subscribed {
                        sub_id: u64::decode(r)?,
                    },
                    id,
                )
            }
            TAG_ACK => reply(Reply::Ack, u64::decode(r)?),
            TAG_ADVICE_REPLY => {
                let id = u64::decode(r)?;
                reply(
                    Reply::Advice(Box::new(crate::advice::AdviceReply::decode(r)?)),
                    id,
                )
            }
            TAG_COMPARE_REPLY => {
                let id = u64::decode(r)?;
                reply(
                    Reply::Compare(Box::new(crate::advice::CompareReply::decode(r)?)),
                    id,
                )
            }
            TAG_PROCESSES_REPLY => {
                let id = u64::decode(r)?;
                reply(Reply::Processes(Option::decode(r)?), id)
            }
            TAG_TIMELINE_REPLY => {
                let id = u64::decode(r)?;
                reply(
                    Reply::Timeline(Box::new(crate::timeline::TimelineReply::decode(r)?)),
                    id,
                )
            }
            TAG_EXPLAIN_REPLY => {
                let id = u64::decode(r)?;
                reply(
                    Reply::Explain(Box::new(crate::timeline::ExplainReply::decode(r)?)),
                    id,
                )
            }
            TAG_HEALTH_REPLY => {
                let id = u64::decode(r)?;
                reply(Reply::Health(crate::health::HealthReply::decode(r)?), id)
            }
            TAG_SERIES_MEANS => {
                let id = u64::decode(r)?;
                reply(Reply::SeriesMeans(SeriesMeans::decode(r)?), id)
            }
            TAG_SESSIONS_REPLY => {
                let id = u64::decode(r)?;
                reply(
                    Reply::Sessions(Box::new(crate::sessions::SessionsReply::decode(r)?)),
                    id,
                )
            }
            TAG_ADVICE_STATUS_REPLY => {
                let id = u64::decode(r)?;
                reply(
                    Reply::AdviceStatus(Box::new(crate::advice::AdviceStatusReply::decode(r)?)),
                    id,
                )
            }
            TAG_SERIES_COVERAGE => {
                let id = u64::decode(r)?;
                reply(Reply::SeriesCoverage(SeriesCoverage::decode(r)?), id)
            }
            TAG_SETTINGS_REPLY => {
                let id = u64::decode(r)?;
                reply(
                    Reply::Settings(Box::new(crate::settings::SettingsReply::decode(r)?)),
                    id,
                )
            }
            TAG_HISTORY_SPAN_REPLY => {
                let id = u64::decode(r)?;
                reply(
                    Reply::HistorySpan(crate::settings::HistorySpan::decode(r)?),
                    id,
                )
            }
            TAG_RECORDS_REPLY => {
                let id = u64::decode(r)?;
                reply(Reply::Records(crate::records::Records::decode(r)?), id)
            }
            TAG_TIMELINE_NOT_READ_REPLY => {
                let id = u64::decode(r)?;
                reply(
                    Reply::TimelineNotRead(Box::new(crate::timeline::TimelineNotRead::decode(r)?)),
                    id,
                )
            }
            TAG_SERIES_DATA_NOT_READ => {
                let id = u64::decode(r)?;
                reply(
                    Reply::SeriesDataNotRead(Box::new(SeriesDataNotRead::decode(r)?)),
                    id,
                )
            }
            TAG_SERIES_COVERAGE_NOT_READ => {
                let id = u64::decode(r)?;
                reply(
                    Reply::SeriesCoverageNotRead(Box::new(SeriesCoverageNotRead::decode(r)?)),
                    id,
                )
            }
            TAG_LIVE_FRAME => {
                let id = u64::decode(r)?;
                push(Push::Frame(GroupFrame::decode(r)?), id)
            }
            TAG_LAGGED => {
                let id = u64::decode(r)?;
                push(
                    Push::Lagged {
                        dropped: u64::decode(r)?,
                    },
                    id,
                )
            }
            TAG_ERROR => ServerMessage::Error(ErrorReply::decode(r)?),
            other => {
                return Err(DecodeError::UnknownTag {
                    what: "server message tag",
                    tag: u64::from(other),
                });
            }
        })
    }
}

impl ServerMessage {
    /// Encodes the payload (without the frame prefix); refuses more than 16 MiB.
    pub fn to_payload(&self) -> Result<Vec<u8>, EncodeError> {
        let bytes = to_bytes(self)?;
        if bytes.len() > MAX_RESPONSE_PAYLOAD {
            return Err(EncodeError::TooLarge {
                what: "response",
                max: MAX_RESPONSE_PAYLOAD as u64,
            });
        }
        Ok(bytes)
    }

    /// Decodes one payload (without the frame prefix); refuses more than 16 MiB and trailing bytes.
    pub fn from_payload(payload: &[u8]) -> Result<ServerMessage, DecodeError> {
        if payload.len() > MAX_RESPONSE_PAYLOAD {
            return Err(DecodeError::TooLarge {
                what: "response",
                max: MAX_RESPONSE_PAYLOAD as u64,
            });
        }
        from_bytes(payload)
    }

    /// Encodes a complete frame (prefix and payload); refuses a payload of more than 16 MiB as
    /// [`ServerMessage::to_payload`] does. Item 539: the payload is encoded after the prefix in one buffer, which a
    /// `SeriesData` reply allocates at its final size ([`SeriesData::encoded_len`]); a frame copied from the payload
    /// and the doubling of the encoder's buffer held about three times a reply of 8 MB.
    pub fn to_frame(&self) -> Result<Vec<u8>, EncodeError> {
        let hint = self.frame_len_hint().min(MAX_RESPONSE_PAYLOAD);
        let mut w = Writer::with_capacity(PREFIX_LEN.saturating_add(hint));
        w.bytes(&[0; PREFIX_LEN]);
        self.encode(&mut w)?;
        let mut bytes = w.into_vec();
        let payload = bytes.get(PREFIX_LEN..).unwrap_or_default();
        if payload.len() > MAX_RESPONSE_PAYLOAD {
            return Err(EncodeError::TooLarge {
                what: "response",
                max: MAX_RESPONSE_PAYLOAD as u64,
            });
        }
        let prefix = prefix_for(payload, MAX_RESPONSE_PAYLOAD)?;
        if let Some(head) = bytes.get_mut(..PREFIX_LEN) {
            head.copy_from_slice(&prefix);
        }
        Ok(bytes)
    }

    /// The payload's length where it is worth computing before the encoding: the replies of series columns,
    /// `SeriesData` (up to 9.4 MB for a `perfy export` request), `SeriesMeans` and `SeriesCoverage` (up to about 12 MB
    /// at the request caps, 64 series of 7,200 columns; the window asks up to 7,200 columns per request), and their
    /// not-read forms (v11); 0 for the others, whose buffer grows as they are encoded. A reply beyond the cap is
    /// refused once encoded; the hint never asks more than the cap.
    fn frame_len_hint(&self) -> usize {
        let ServerMessage::Reply { req_id, reply } = self else {
            return 0;
        };
        let body = match reply {
            Reply::SeriesData(data) => data.encoded_len(),
            Reply::SeriesMeans(means) => means.encoded_len(),
            Reply::SeriesCoverage(coverage) => coverage.encoded_len(),
            Reply::SeriesDataNotRead(d) => d.encoded_len(),
            Reply::SeriesCoverageNotRead(c) => c.encoded_len(),
            _ => return 0,
        };
        // The request id, the reply's tag, then the reply.
        varint_len(*req_id).saturating_add(1).saturating_add(body)
    }

    /// Decodes a buffer holding exactly one frame.
    pub fn from_frame(bytes: &[u8]) -> Result<ServerMessage, DecodeError> {
        ServerMessage::from_payload(unframe(bytes, MAX_RESPONSE_PAYLOAD)?)
    }
}
