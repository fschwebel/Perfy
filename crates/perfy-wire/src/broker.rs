//! The broker channel (ipc.md §8 and §9, M4b): fixed-size messages only, so that the LocalSystem broker parses
//! no variable-length data.
//!
//! - [`Hello`] (collector to broker, [`HELLO_LEN`] bytes): magic, protocol version, build id. It is the only
//!   message a broker reads from the broker pipe.
//! - [`Record`] (broker to collector on the broker pipe, and helper to broker on the helper's anonymous pipe,
//!   [`RECORD_LEN`] bytes): a header (magic, kind, source, sequence number, QPC time) and one body: the
//!   broker's [`Body::HelloAck`], a source [`Status`], a Ryzen Master [`RmSample`], or a PawnIO [`BoardSample`]
//!   (one group of board, CPU or DIMM values, M9; protocol 2).
//! - [`Command`] (broker to helper, [`COMMAND_LEN`] bytes): `Resume` (re-initialise the SDK after a resume) and
//!   `Stop`.
//!
//! Every decoder takes exactly its length, refuses a wrong magic, an unknown kind, source, state or command,
//! non-zero reserved bytes, a reason code that is not in `perfy_model::status`, detail text outside
//! printable ASCII, and sample values that are not finite; an absent sample value must be stored as zero. So
//! every accepted input is canonical: `encode(decode(b)) == b`. A finite value outside the physical range of its
//! field is carried as read: the collector stores it flagged IMPLAUSIBLE (DEC-125).

use crate::codec::{DecodeError, EncodeError};
use perfy_model::status::ReasonCode;

/// The broker pipe of the installed broker service (`\\.\pipe\Perfy.Broker.v1`).
pub const PIPE_NAME: &str = "Perfy.Broker.v1";
/// The broker service name.
pub const SERVICE_NAME: &str = "PerfyBroker";
/// The protocol version of the broker channel; any change of a layout below bumps it (2: the `pawnio` source
/// and its board samples, M9).
pub const PROTO_VERSION: u32 = 2;

/// The broker pipe's descriptor (ipc.md §8): owner `owner` with full control (so it can add instances), client
/// rights (`FILE_GENERIC_READ | FILE_WRITE_DATA`) for `client` only, protected DACL, no other entry. Production:
/// `pipe_sddl(SYSTEM_SID, COLLECTOR_SERVICE_SID)` (`perfy_model::accounts`); the console host passes its own
/// user as owner and the client it accepts. The SIDs are checked by the descriptor parser of the caller.
pub fn pipe_sddl(owner: &str, client: &str) -> String {
    format!(
        "O:{owner}D:P(A;;FA;;;{owner})(A;;0x{:08X};;;{client})",
        perfy_model::accounts::PIPE_CLIENT_MASK
    )
}

/// Length of [`Hello`].
pub const HELLO_LEN: usize = 72;
/// Length of every [`Record`].
pub const RECORD_LEN: usize = 128;
/// Length of every [`Command`].
pub const COMMAND_LEN: usize = 16;
/// Longest build id (as the UI pipe's `Hello`).
pub const MAX_BUILD_ID: usize = 64;
/// Length of the detail text of a [`Status`].
pub const DETAIL_LEN: usize = 64;

const HELLO_MAGIC: [u8; 4] = *b"PBH1";
const RECORD_MAGIC: [u8; 4] = *b"PBR1";
const COMMAND_MAGIC: [u8; 4] = *b"PBC1";

/// Offsets of the record layout.
const HEADER_LEN: usize = 24;
const STATUS_DETAIL: usize = 32;
const SAMPLE_VALUES: usize = 32;
const SAMPLE_END: usize = SAMPLE_VALUES + 4 * RmField::COUNT;
/// Board samples: group at 24, flags at 25, zero at 26-27, presence mask at 28, values from 32 to the end.
const BOARD_FLAGS: usize = HEADER_LEN + 1;
const BOARD_MASK: usize = HEADER_LEN + 4;
const BOARD_VALUES_AT: usize = 32;

/// The `Hello` the collector sends first on the broker pipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    pub proto_version: u32,
    /// 1 to 64 printable ASCII characters without spaces (product version and revision).
    pub build_id: String,
}

fn is_build_id(text: &str) -> bool {
    (1..=MAX_BUILD_ID).contains(&text.len()) && text.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

/// The bytes of `buf` from `at` on, at most `len` of them, as a fixed-size array (zero-filled where `buf`
/// is shorter; callers pass lengths that fit).
fn chunk<const N: usize>(buf: &[u8], at: usize) -> [u8; N] {
    let mut out = [0u8; N];
    if let Some(src) = buf.get(at..at.saturating_add(N)) {
        out.copy_from_slice(src);
    }
    out
}

/// Offset of the value of field `i` in a sample record.
fn value_at(i: usize) -> usize {
    SAMPLE_VALUES.saturating_add(i.saturating_mul(4))
}

fn put(buf: &mut [u8], at: usize, bytes: &[u8]) {
    if let Some(dst) = buf.get_mut(at..at.saturating_add(bytes.len())) {
        dst.copy_from_slice(bytes);
    }
}

fn all_zero(buf: &[u8], from: usize, to: usize) -> bool {
    buf.get(from..to).is_some_and(|b| b.iter().all(|&x| x == 0))
}

/// A NUL-padded ASCII text field: the text, then only NULs. `allowed` decides the text's bytes.
fn padded_text(field: &[u8], allowed: impl Fn(u8) -> bool) -> Option<String> {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    let (text, pad) = field.split_at(end);
    if !pad.iter().all(|&b| b == 0) || !text.iter().all(|&b| allowed(b)) {
        return None;
    }
    String::from_utf8(text.to_vec()).ok()
}

impl Hello {
    /// This build's `Hello`.
    pub fn new(build_id: &str) -> Hello {
        Hello {
            proto_version: PROTO_VERSION,
            build_id: build_id.to_owned(),
        }
    }

    pub fn encode(&self) -> Result<[u8; HELLO_LEN], EncodeError> {
        if !is_build_id(&self.build_id) {
            return Err(EncodeError::Invalid("build id"));
        }
        let mut out = [0u8; HELLO_LEN];
        put(&mut out, 0, &HELLO_MAGIC);
        put(&mut out, 4, &self.proto_version.to_le_bytes());
        put(&mut out, 8, self.build_id.as_bytes());
        Ok(out)
    }

    /// Decodes exactly [`HELLO_LEN`] bytes. The protocol version is returned as sent (the broker compares
    /// it with its own); the build id must be well formed.
    pub fn decode(bytes: &[u8]) -> Result<Hello, DecodeError> {
        if bytes.len() != HELLO_LEN {
            return Err(DecodeError::Invalid("hello length"));
        }
        if chunk::<4>(bytes, 0) != HELLO_MAGIC {
            return Err(DecodeError::Invalid("hello magic"));
        }
        let proto_version = u32::from_le_bytes(chunk(bytes, 4));
        let field = bytes.get(8..HELLO_LEN).unwrap_or(&[]);
        let build_id = padded_text(field, |b| (0x21..=0x7e).contains(&b))
            .filter(|t| is_build_id(t))
            .ok_or(DecodeError::Invalid("hello build id"))?;
        Ok(Hello {
            proto_version,
            build_id,
        })
    }
}

/// The source a record belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    /// The broker itself (`HelloAck`).
    Broker,
    /// The Ryzen Master Monitoring SDK helper.
    Rmsdk,
    /// The PawnIO helper (board, CPU and DIMM sensors, M9).
    Pawnio,
}

impl Source {
    /// The helper sources, in code order.
    pub const HELPERS: [Source; 2] = [Source::Rmsdk, Source::Pawnio];

    pub fn code(self) -> u8 {
        match self {
            Source::Broker => 0,
            Source::Rmsdk => 1,
            Source::Pawnio => 2,
        }
    }

    fn from_code(code: u8) -> Option<Source> {
        match code {
            0 => Some(Source::Broker),
            1 => Some(Source::Rmsdk),
            2 => Some(Source::Pawnio),
            _ => None,
        }
    }

    /// The source's name in logs and events (`rmsdk`, `pawnio`), also the collector's source name.
    pub fn name(self) -> &'static str {
        match self {
            Source::Broker => "broker",
            Source::Rmsdk => "rmsdk",
            Source::Pawnio => "pawnio",
        }
    }
}

/// The state of a source as the broker (or its helper) reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum State {
    /// The helper is being started or initialised.
    Starting,
    /// The helper initialised the vendor code; samples follow.
    Running,
    /// The source cannot run now (the reason says why); the broker retries.
    Unavailable,
    /// The source is switched off until an administrator re-enables it: a safety stop (`UnexpectedSideEffect`) or
    /// the source's switch in `config.toml` (`DisabledByConfig`, item 499).
    Disabled,
}

impl State {
    fn code(self) -> u8 {
        match self {
            State::Starting => 1,
            State::Running => 2,
            State::Unavailable => 3,
            State::Disabled => 4,
        }
    }

    fn from_code(code: u8) -> Option<State> {
        match code {
            1 => Some(State::Starting),
            2 => Some(State::Running),
            3 => Some(State::Unavailable),
            4 => Some(State::Disabled),
            _ => None,
        }
    }
}

/// The `code` of the broker's `Disabled{UnexpectedSideEffect}` while its mark (`RmsdkDisabled`, `PawnioDisabled`)
/// could not be written (OFF-EDGE, #120, DEC-173, BC-2862): the stop is held in the broker's memory only, so
/// deleting the mark finds nothing; the broker writes it again at every recheck and publishes the same state with
/// code 0 once it holds. The collector reports such a stop as `ReasonCode::StopNotRecorded`; any other code of a
/// safety stop is read as a recorded one. Only the supervisor publishes `Disabled` (a helper's `Unavailable` or
/// `Disabled` is republished as `Unavailable`), so a helper cannot produce this pair. The value is part of the
/// channel (append-only, as the reason codes): never renumber it.
pub const CODE_MARK_NOT_WRITTEN: u32 = 1;

/// A source status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    /// The reason of an Unavailable or Disabled state (`perfy_model::status::ReasonCode`).
    pub reason: Option<ReasonCode>,
    /// A number that refines the reason (an exit code, a Win32 error, a shim code, or for the broker's safety
    /// stop [`CODE_MARK_NOT_WRITTEN`]), or 0.
    pub code: u32,
    /// At most [`DETAIL_LEN`] printable ASCII characters (0x20 to 0x7E).
    pub detail: String,
}

impl Status {
    /// A status with a detail text cut to [`DETAIL_LEN`] characters and with every byte outside printable
    /// ASCII replaced by `?`.
    pub fn new(state: State, reason: Option<ReasonCode>, code: u32, detail: &str) -> Status {
        let detail = detail
            .chars()
            .map(|c| if (' '..='~').contains(&c) { c } else { '?' })
            .take(DETAIL_LEN)
            .collect();
        Status {
            state,
            reason,
            code,
            detail,
        }
    }
}

/// The fields of a Ryzen Master sample, in their record order (`GetCPUParameters`, sensors.md §3.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RmField {
    /// `dTemperature`: Tctl, °C.
    Temperature,
    /// `fPPTValue`, W.
    PptValue,
    /// `fPPTLimit`, W.
    PptLimit,
    /// `fTDCValue_VDD`, A.
    TdcValue,
    /// `fTDCLimit_VDD`, A.
    TdcLimit,
    /// `fEDCValue_VDD`, A.
    EdcValue,
    /// `fEDCLimit_VDD`, A.
    EdcLimit,
    /// `fcHTCLimit`, °C.
    HtcLimit,
    /// `dPeakCoreVoltage`, V.
    PeakCoreVoltage,
    /// `dAvgCoreVoltage`, V.
    AvgCoreVoltage,
    /// `dSocVoltage`, V.
    SocVoltage,
    /// `dPeakSpeed`, MHz.
    PeakSpeed,
    /// `fVDDCR_VDD_Power`, W.
    VddPower,
    /// `fVDDCR_SOC_Power`, W.
    SocPower,
    /// `fFCLKP0Freq`, MHz.
    FclkFreq,
    /// `fCCLK_Fmax`, MHz.
    CclkFmax,
}

impl RmField {
    pub const COUNT: usize = 16;
    pub const ALL: [RmField; RmField::COUNT] = [
        RmField::Temperature,
        RmField::PptValue,
        RmField::PptLimit,
        RmField::TdcValue,
        RmField::TdcLimit,
        RmField::EdcValue,
        RmField::EdcLimit,
        RmField::HtcLimit,
        RmField::PeakCoreVoltage,
        RmField::AvgCoreVoltage,
        RmField::SocVoltage,
        RmField::PeakSpeed,
        RmField::VddPower,
        RmField::SocPower,
        RmField::FclkFreq,
        RmField::CclkFmax,
    ];

    fn index(self) -> usize {
        RmField::ALL.iter().position(|f| *f == self).unwrap_or(0)
    }
}

/// One Ryzen Master sample: each field present or absent (the SDK's -1, or a value that is not finite). A
/// present value may lie outside the field's physical range (DEC-125: the collector flags it IMPLAUSIBLE).
#[derive(Debug, Clone, PartialEq)]
pub struct RmSample {
    /// Cores the SDK reported (`EffectiveFreqData.uLength`, at most 1024).
    pub cores: u16,
    pub values: [Option<f32>; RmField::COUNT],
}

/// Most cores a sample may report.
pub const MAX_CORES: u16 = 1024;

impl RmSample {
    /// A sample from raw SDK values in [`RmField::ALL`] order: -1 (the SDK's "not available") and non-finite
    /// values become absent; every other value is kept as read (DEC-125), a finite one beyond the f32 range as
    /// the largest f32 of its sign (still implausible, never an infinity).
    pub fn from_raw(cores: u32, raw: &[f64; RmField::COUNT]) -> RmSample {
        let mut values = [None; RmField::COUNT];
        for (slot, &v) in values.iter_mut().zip(raw) {
            if v != -1.0 && v.is_finite() {
                #[allow(clippy::cast_possible_truncation)]
                let v32 = v.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32;
                *slot = Some(v32);
            }
        }
        RmSample {
            cores: u16::try_from(cores).unwrap_or(MAX_CORES).min(MAX_CORES),
            values,
        }
    }

    pub fn get(&self, field: RmField) -> Option<f32> {
        self.values.get(field.index()).copied().flatten()
    }
}

/// Values per board sample (the record's room after the header, the group, the flags and the mask).
pub const BOARD_VALUES: usize = 24;

/// The group of values a board sample carries (append-only codes). A value's index in the sample is its input
/// number: the profile order of the Super I/O inputs, Tctl then CCD 0 to 7, the DIMM's SPD address minus 0x50, the
/// fixed fields of [`BoardGroup::IntelPackage`], or the core rank of the Intel per-core groups (cores ranked by
/// their lowest logical processor, cpu-support.md §5.1; cores beyond [`BOARD_VALUES`] are absent).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BoardGroup {
    /// Super I/O temperatures, °C.
    SuperIoTemperature,
    /// Super I/O input voltages after the board's dividers, V.
    SuperIoVoltage,
    /// Fan speeds, rpm.
    SuperIoFanSpeed,
    /// Fan duties, ratio.
    SuperIoFanDuty,
    /// Tctl (index 0), then CCD 0 to 7 (indexes 1 to 8), °C.
    CpuTemperature,
    /// SPD5118 temperatures of the DIMMs at SMBus 0x50 to 0x57, °C.
    DimmTemperature,
    /// Intel package values from IntelMSR (cpu-support.md §4.3): 0 package temperature (°C), 1 temperature limit
    /// (°C), 2 the `cpu.throttle` mask (an exact integer below 2^24), 3 PL1 (W), 4 PL2 (W), 5 Tau (s).
    IntelPackage,
    /// Intel core temperatures (°C) by core rank.
    IntelCoreTemperature,
    /// Intel core voltages (VID, V) by core rank.
    IntelCoreVoltage,
}

impl BoardGroup {
    pub const ALL: [BoardGroup; 9] = [
        BoardGroup::SuperIoTemperature,
        BoardGroup::SuperIoVoltage,
        BoardGroup::SuperIoFanSpeed,
        BoardGroup::SuperIoFanDuty,
        BoardGroup::CpuTemperature,
        BoardGroup::DimmTemperature,
        BoardGroup::IntelPackage,
        BoardGroup::IntelCoreTemperature,
        BoardGroup::IntelCoreVoltage,
    ];

    /// The number of fields of [`BoardGroup::IntelPackage`].
    pub const INTEL_PACKAGE_FIELDS: usize = 6;

    fn code(self) -> u8 {
        match self {
            BoardGroup::SuperIoTemperature => 1,
            BoardGroup::SuperIoVoltage => 2,
            BoardGroup::SuperIoFanSpeed => 3,
            BoardGroup::SuperIoFanDuty => 4,
            BoardGroup::CpuTemperature => 5,
            BoardGroup::DimmTemperature => 6,
            BoardGroup::IntelPackage => 7,
            BoardGroup::IntelCoreTemperature => 8,
            BoardGroup::IntelCoreVoltage => 9,
        }
    }

    fn from_code(code: u8) -> Option<BoardGroup> {
        BoardGroup::ALL.into_iter().find(|g| g.code() == code)
    }

    /// How many values the group may carry (inputs beyond are always absent).
    pub fn capacity(self) -> usize {
        use perfy_model::board::{nct6687, spd5118, zen_thermal};
        match self {
            BoardGroup::SuperIoTemperature
            | BoardGroup::SuperIoVoltage
            | BoardGroup::SuperIoFanSpeed
            | BoardGroup::SuperIoFanDuty => nct6687::MAX_INPUTS,
            BoardGroup::CpuTemperature => 1 + zen_thermal::MAX_CCDS,
            BoardGroup::DimmTemperature => spd5118::ADDRESSES.count(),
            BoardGroup::IntelPackage => BoardGroup::INTEL_PACKAGE_FIELDS,
            BoardGroup::IntelCoreTemperature | BoardGroup::IntelCoreVoltage => BOARD_VALUES,
        }
    }
}

/// One group of PawnIO values. `contended`: another tool held the bus for the whole wait, so the cycle was
/// skipped and every value is absent.
#[derive(Debug, Clone, PartialEq)]
pub struct BoardSample {
    pub group: BoardGroup,
    pub contended: bool,
    pub values: [Option<f32>; BOARD_VALUES],
}

impl BoardSample {
    /// A sample of `group` from decoded values in input order: values beyond the group's capacity and
    /// non-finite values become absent; a finite value outside the group's physical range is kept as decoded
    /// (DEC-125: the collector flags it IMPLAUSIBLE).
    pub fn new(group: BoardGroup, decoded: &[Option<f32>]) -> BoardSample {
        let mut values = [None; BOARD_VALUES];
        for (slot, v) in values.iter_mut().zip(decoded).take(group.capacity()) {
            *slot = v.filter(|v| v.is_finite());
        }
        BoardSample {
            group,
            contended: false,
            values,
        }
    }

    /// The sample of a skipped (contended) cycle.
    pub fn contended(group: BoardGroup) -> BoardSample {
        BoardSample {
            group,
            contended: true,
            values: [None; BOARD_VALUES],
        }
    }

    pub fn get(&self, input: usize) -> Option<f32> {
        self.values.get(input).copied().flatten()
    }
}

/// The body of a record.
#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    /// The broker accepted the `Hello` (first record on the broker pipe).
    HelloAck {
        proto_version: u32,
    },
    Status(Status),
    Sample(RmSample),
    /// Boxed: a board sample is the largest body.
    Board(Box<BoardSample>),
}

/// One fixed-size record.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub source: Source,
    /// Increases by one per record of a stream (a helper's, or one broker connection's).
    pub seq: u64,
    /// `QueryPerformanceCounter` when the record was made (samples: when the SDK was read). QPC is one clock
    /// for the whole machine, so the collector compares it with its own.
    pub qpc: u64,
    pub body: Body,
}

const KIND_HELLO_ACK: u8 = 1;
const KIND_STATUS: u8 = 2;
const KIND_SAMPLE: u8 = 3;
const KIND_BOARD: u8 = 4;

/// Offset of value `i` in a board sample record.
fn board_value_at(i: usize) -> usize {
    BOARD_VALUES_AT.saturating_add(i.saturating_mul(4))
}

impl Record {
    pub fn encode(&self) -> Result<[u8; RECORD_LEN], EncodeError> {
        let mut out = [0u8; RECORD_LEN];
        put(&mut out, 0, &RECORD_MAGIC);
        put(&mut out, 5, &[self.source.code()]);
        put(&mut out, 8, &self.seq.to_le_bytes());
        put(&mut out, 16, &self.qpc.to_le_bytes());
        match &self.body {
            Body::HelloAck { proto_version } => {
                if self.source != Source::Broker {
                    return Err(EncodeError::Invalid("a HelloAck comes from the broker"));
                }
                put(&mut out, 4, &[KIND_HELLO_ACK]);
                put(&mut out, HEADER_LEN, &proto_version.to_le_bytes());
            }
            Body::Status(s) => {
                if self.source == Source::Broker {
                    return Err(EncodeError::Invalid("a status belongs to a source"));
                }
                if s.detail.len() > DETAIL_LEN
                    || !s.detail.bytes().all(|b| (0x20..=0x7e).contains(&b))
                {
                    return Err(EncodeError::Invalid("status detail"));
                }
                if matches!(s.state, State::Unavailable | State::Disabled) != s.reason.is_some() {
                    return Err(EncodeError::Invalid(
                        "a reason goes with Unavailable and Disabled only",
                    ));
                }
                put(&mut out, 4, &[KIND_STATUS]);
                put(&mut out, HEADER_LEN, &[s.state.code()]);
                let reason = s.reason.map_or(0, ReasonCode::code);
                put(&mut out, HEADER_LEN + 2, &reason.to_le_bytes());
                put(&mut out, HEADER_LEN + 4, &s.code.to_le_bytes());
                put(&mut out, STATUS_DETAIL, s.detail.as_bytes());
            }
            Body::Sample(sample) => {
                if self.source != Source::Rmsdk {
                    return Err(EncodeError::Invalid("a sample comes from the rmsdk source"));
                }
                if sample.cores > MAX_CORES {
                    return Err(EncodeError::Invalid("sample core count"));
                }
                put(&mut out, 4, &[KIND_SAMPLE]);
                let mut present = 0u32;
                for (i, value) in sample.values.iter().enumerate() {
                    if let Some(v) = value {
                        if !v.is_finite() {
                            return Err(EncodeError::Invalid("sample value not finite"));
                        }
                        present |= 1 << i;
                        put(&mut out, value_at(i), &v.to_le_bytes());
                    }
                }
                put(&mut out, HEADER_LEN, &present.to_le_bytes());
                put(&mut out, HEADER_LEN + 4, &sample.cores.to_le_bytes());
            }
            Body::Board(b) => {
                if self.source != Source::Pawnio {
                    return Err(EncodeError::Invalid(
                        "a board sample comes from the pawnio source",
                    ));
                }
                put(&mut out, 4, &[KIND_BOARD]);
                put(&mut out, HEADER_LEN, &[b.group.code()]);
                put(&mut out, BOARD_FLAGS, &[u8::from(b.contended)]);
                let mut present = 0u32;
                for (i, value) in b.values.iter().enumerate() {
                    let Some(v) = value else { continue };
                    if b.contended || i >= b.group.capacity() || !v.is_finite() {
                        return Err(EncodeError::Invalid("board sample value"));
                    }
                    present |= 1 << i;
                    put(&mut out, board_value_at(i), &v.to_le_bytes());
                }
                put(&mut out, BOARD_MASK, &present.to_le_bytes());
            }
        }
        Ok(out)
    }

    /// Decodes exactly [`RECORD_LEN`] bytes.
    pub fn decode(bytes: &[u8]) -> Result<Record, DecodeError> {
        if bytes.len() != RECORD_LEN {
            return Err(DecodeError::Invalid("record length"));
        }
        if chunk::<4>(bytes, 0) != RECORD_MAGIC {
            return Err(DecodeError::Invalid("record magic"));
        }
        let kind = chunk::<1>(bytes, 4)[0];
        let source_code = chunk::<1>(bytes, 5)[0];
        let source = Source::from_code(source_code).ok_or(DecodeError::UnknownTag {
            what: "record source",
            tag: u64::from(source_code),
        })?;
        if !all_zero(bytes, 6, 8) {
            return Err(DecodeError::Invalid("record reserved bytes"));
        }
        let seq = u64::from_le_bytes(chunk(bytes, 8));
        let qpc = u64::from_le_bytes(chunk(bytes, 16));
        let body = match kind {
            KIND_HELLO_ACK => {
                if source != Source::Broker || !all_zero(bytes, HEADER_LEN + 4, RECORD_LEN) {
                    return Err(DecodeError::Invalid("hello ack"));
                }
                Body::HelloAck {
                    proto_version: u32::from_le_bytes(chunk(bytes, HEADER_LEN)),
                }
            }
            KIND_STATUS => Body::Status(decode_status(bytes, source)?),
            KIND_SAMPLE => Body::Sample(decode_sample(bytes, source)?),
            KIND_BOARD => Body::Board(Box::new(decode_board(bytes, source)?)),
            other => {
                return Err(DecodeError::UnknownTag {
                    what: "record kind",
                    tag: u64::from(other),
                });
            }
        };
        Ok(Record {
            source,
            seq,
            qpc,
            body,
        })
    }
}

fn decode_status(bytes: &[u8], source: Source) -> Result<Status, DecodeError> {
    if source == Source::Broker {
        return Err(DecodeError::Invalid("a status belongs to a source"));
    }
    let state_code = chunk::<1>(bytes, HEADER_LEN)[0];
    let state = State::from_code(state_code).ok_or(DecodeError::UnknownTag {
        what: "status state",
        tag: u64::from(state_code),
    })?;
    if !all_zero(bytes, HEADER_LEN + 1, HEADER_LEN + 2)
        || !all_zero(bytes, STATUS_DETAIL + DETAIL_LEN, RECORD_LEN)
    {
        return Err(DecodeError::Invalid("status reserved bytes"));
    }
    let reason_code = u16::from_le_bytes(chunk(bytes, HEADER_LEN + 2));
    let reason = match reason_code {
        0 => None,
        c => Some(ReasonCode::from_code(c).ok_or(DecodeError::UnknownTag {
            what: "status reason",
            tag: u64::from(c),
        })?),
    };
    if matches!(state, State::Unavailable | State::Disabled) != reason.is_some() {
        return Err(DecodeError::Invalid("status reason"));
    }
    let code = u32::from_le_bytes(chunk(bytes, HEADER_LEN + 4));
    let field = bytes
        .get(STATUS_DETAIL..STATUS_DETAIL + DETAIL_LEN)
        .unwrap_or(&[]);
    let detail = padded_text(field, |b| (0x20..=0x7e).contains(&b))
        .ok_or(DecodeError::Invalid("status detail"))?;
    Ok(Status {
        state,
        reason,
        code,
        detail,
    })
}

fn decode_sample(bytes: &[u8], source: Source) -> Result<RmSample, DecodeError> {
    if source != Source::Rmsdk {
        return Err(DecodeError::Invalid("a sample comes from the rmsdk source"));
    }
    let present = u32::from_le_bytes(chunk(bytes, HEADER_LEN));
    if present >> RmField::COUNT != 0 {
        return Err(DecodeError::Invalid("sample field mask"));
    }
    let cores = u16::from_le_bytes(chunk(bytes, HEADER_LEN + 4));
    if cores > MAX_CORES {
        return Err(DecodeError::Invalid("sample core count"));
    }
    if !all_zero(bytes, HEADER_LEN + 6, SAMPLE_VALUES) || !all_zero(bytes, SAMPLE_END, RECORD_LEN) {
        return Err(DecodeError::Invalid("sample reserved bytes"));
    }
    let mut values = [None; RmField::COUNT];
    for (i, slot) in values.iter_mut().enumerate() {
        let raw = chunk::<4>(bytes, value_at(i));
        if present & (1 << i) == 0 {
            if raw != [0; 4] {
                return Err(DecodeError::Invalid("an absent sample value is not zero"));
            }
            continue;
        }
        let v = f32::from_le_bytes(raw);
        if !v.is_finite() {
            return Err(DecodeError::Invalid("sample value not finite"));
        }
        *slot = Some(v);
    }
    Ok(RmSample { cores, values })
}

fn decode_board(bytes: &[u8], source: Source) -> Result<BoardSample, DecodeError> {
    if source != Source::Pawnio {
        return Err(DecodeError::Invalid(
            "a board sample comes from the pawnio source",
        ));
    }
    let code = chunk::<1>(bytes, HEADER_LEN)[0];
    let group = BoardGroup::from_code(code).ok_or(DecodeError::UnknownTag {
        what: "board group",
        tag: u64::from(code),
    })?;
    let contended = match chunk::<1>(bytes, BOARD_FLAGS)[0] {
        0 => false,
        1 => true,
        _ => return Err(DecodeError::Invalid("board sample flags")),
    };
    if !all_zero(bytes, BOARD_FLAGS + 1, BOARD_MASK) {
        return Err(DecodeError::Invalid("board sample reserved bytes"));
    }
    let present = u32::from_le_bytes(chunk(bytes, BOARD_MASK));
    if present >> group.capacity() != 0 || (contended && present != 0) {
        return Err(DecodeError::Invalid("board sample mask"));
    }
    let mut values = [None; BOARD_VALUES];
    for (i, slot) in values.iter_mut().enumerate() {
        let raw = chunk::<4>(bytes, board_value_at(i));
        if present & (1 << i) == 0 {
            if raw != [0; 4] {
                return Err(DecodeError::Invalid("an absent board value is not zero"));
            }
            continue;
        }
        let v = f32::from_le_bytes(raw);
        if !v.is_finite() {
            return Err(DecodeError::Invalid("board value not finite"));
        }
        *slot = Some(v);
    }
    Ok(BoardSample {
        group,
        contended,
        values,
    })
}

/// A command from the broker to its helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// The system resumed: re-initialise the vendor code.
    Resume,
    /// Stop sampling, release the vendor code and exit.
    Stop,
}

impl Command {
    pub fn encode(self) -> [u8; COMMAND_LEN] {
        let mut out = [0u8; COMMAND_LEN];
        put(&mut out, 0, &COMMAND_MAGIC);
        let code: u32 = match self {
            Command::Resume => 1,
            Command::Stop => 2,
        };
        put(&mut out, 4, &code.to_le_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Command, DecodeError> {
        if bytes.len() != COMMAND_LEN {
            return Err(DecodeError::Invalid("command length"));
        }
        if chunk::<4>(bytes, 0) != COMMAND_MAGIC || !all_zero(bytes, 8, COMMAND_LEN) {
            return Err(DecodeError::Invalid("command"));
        }
        match u32::from_le_bytes(chunk(bytes, 4)) {
            1 => Ok(Command::Resume),
            2 => Ok(Command::Stop),
            other => Err(DecodeError::UnknownTag {
                what: "command",
                tag: u64::from(other),
            }),
        }
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used)]
mod tests {
    use super::*;
    use perfy_testkit::check;

    fn sample() -> RmSample {
        let mut raw = [-1.0; RmField::COUNT];
        raw[0] = 78.25;
        raw[1] = 77.7;
        raw[2] = 200.0;
        raw[8] = 1.352;
        raw[11] = 5212.0;
        RmSample::from_raw(16, &raw)
    }

    fn records() -> Vec<Record> {
        vec![
            Record {
                source: Source::Broker,
                seq: 0,
                qpc: 0,
                body: Body::HelloAck { proto_version: 1 },
            },
            Record {
                source: Source::Rmsdk,
                seq: 7,
                qpc: 123_456_789,
                body: Body::Status(Status::new(
                    State::Unavailable,
                    Some(ReasonCode::DriverNotRunning),
                    4,
                    "the driver service is not running",
                )),
            },
            Record {
                source: Source::Rmsdk,
                seq: 8,
                qpc: 123_456_790,
                body: Body::Status(Status::new(State::Running, None, 0, "")),
            },
            Record {
                source: Source::Rmsdk,
                seq: u64::MAX,
                qpc: u64::MAX,
                body: Body::Sample(sample()),
            },
            Record {
                source: Source::Pawnio,
                seq: 9,
                qpc: 77,
                body: Body::Board(Box::new(board())),
            },
            Record {
                source: Source::Pawnio,
                seq: 10,
                qpc: 78,
                body: Body::Board(Box::new(BoardSample::contended(
                    BoardGroup::DimmTemperature,
                ))),
            },
        ]
    }

    fn board() -> BoardSample {
        BoardSample::new(
            BoardGroup::CpuTemperature,
            &[Some(61.5), Some(58.25), None, Some(-60.0), Some(f32::NAN)],
        )
    }

    /// Board samples keep the finite values within the group's capacity, in input order; a value outside its
    /// physical range is kept for the collector's plausibility check (DEC-125), a non-finite one is absent.
    #[test]
    fn board_samples_keep_finite_inputs_in_order() {
        let b = board();
        assert_eq!(
            (b.get(0), b.get(1), b.get(2), b.get(3), b.get(4)),
            (Some(61.5), Some(58.25), None, Some(-60.0), None)
        );
        let many = BoardSample::new(BoardGroup::DimmTemperature, &[Some(30.0); BOARD_VALUES]);
        assert_eq!(many.values.iter().flatten().count(), 8, "8 DIMM slots");
        let fans = BoardSample::new(
            BoardGroup::SuperIoFanDuty,
            &[Some(0.5), Some(1.5), Some(f32::INFINITY)],
        );
        assert_eq!(
            (fans.get(0), fans.get(1), fans.get(2)),
            (Some(0.5), Some(1.5), None)
        );
        assert_eq!(BoardGroup::CpuTemperature.capacity(), 9);
        assert_eq!(Source::Pawnio.name(), "pawnio");
    }

    /// cpu-support.md §4.3: the Intel groups are appended as codes 7 to 9 (the codes of groups 1 to 6 are
    /// unchanged), the package group carries six fields and the per-core groups one value per core rank; the
    /// throttle mask travels exactly.
    #[test]
    fn the_intel_groups_are_appended_with_their_capacities() {
        let codes: Vec<u8> = BoardGroup::ALL.iter().map(|g| g.code()).collect();
        assert_eq!(codes, [1, 2, 3, 4, 5, 6, 7, 8, 9]);
        for (g, code) in BoardGroup::ALL.iter().zip(1u8..) {
            assert_eq!(BoardGroup::from_code(code), Some(*g));
        }
        assert_eq!(BoardGroup::from_code(10), None);
        assert_eq!(BoardGroup::IntelPackage.capacity(), 6);
        assert_eq!(BoardGroup::IntelCoreTemperature.capacity(), BOARD_VALUES);
        assert_eq!(BoardGroup::IntelCoreVoltage.capacity(), BOARD_VALUES);
        let mask = 0x1FF as f32;
        let p = BoardSample::new(
            BoardGroup::IntelPackage,
            &[
                Some(71.0),
                Some(100.0),
                Some(mask),
                Some(125.0),
                Some(4095.875),
                Some(28.0),
                Some(1.0),
            ],
        );
        let r = Record {
            source: Source::Pawnio,
            seq: 1,
            qpc: 2,
            body: Body::Board(Box::new(p.clone())),
        };
        let back = Record::decode(&r.encode().unwrap()).unwrap();
        assert_eq!(back.body, Body::Board(Box::new(p)));
        let Body::Board(b) = back.body else {
            unreachable!()
        };
        assert_eq!(b.get(2).map(|m| m as u32), Some(0x1FF));
        assert_eq!(b.get(6), None, "beyond the six fields");
    }

    #[test]
    fn messages_round_trip_canonically() {
        for r in records() {
            let bytes = r.encode().unwrap();
            assert_eq!(Record::decode(&bytes).unwrap(), r);
        }
        let hello = Hello::new("0.1.0");
        let bytes = hello.encode().unwrap();
        assert_eq!(Hello::decode(&bytes).unwrap(), hello);
        for c in [Command::Resume, Command::Stop] {
            assert_eq!(Command::decode(&c.encode()).unwrap(), c);
        }
    }

    /// OFF-EDGE (#120, DEC-173): the safety stop's code crosses the channel as it was published, the named one, 0
    /// (a recorded stop, and every stop of a broker before the code) and a value no build names alike, so the
    /// collector, not the decoder, decides what a code means; the layout is unchanged (protocol 2).
    #[test]
    fn a_safety_stop_keeps_its_code_whatever_its_value() {
        assert_eq!(CODE_MARK_NOT_WRITTEN, 1, "the value is part of the channel");
        for code in [CODE_MARK_NOT_WRITTEN, 0, 2, u32::MAX] {
            let r = Record {
                source: Source::Pawnio,
                seq: 3,
                qpc: 4,
                body: Body::Status(Status::new(
                    State::Disabled,
                    Some(ReasonCode::UnexpectedSideEffect),
                    code,
                    "PawnioDisabled not written: UnexpectedSideEffect: 1 side effect(s)",
                )),
            };
            let bytes = r.encode().unwrap();
            assert_eq!(bytes.len(), RECORD_LEN);
            let back = Record::decode(&bytes).unwrap();
            assert_eq!(back, r);
            let Body::Status(st) = back.body else {
                panic!("not a status: {back:?}");
            };
            assert_eq!(st.code, code);
        }
    }

    /// The SDK's -1 and non-finite values are absent; any other value is kept as read, inside a field's
    /// physical range or not (DEC-125: the collector flags it IMPLAUSIBLE), and one beyond the f32 range keeps
    /// its sign at the largest f32, so it stays implausible rather than becoming an infinity.
    #[test]
    fn raw_sdk_values_map_minus_one_and_non_finite_to_absent_and_keep_the_rest() {
        let s = sample();
        assert_eq!(s.get(RmField::Temperature), Some(78.25));
        assert_eq!(s.get(RmField::PptLimit), Some(200.0));
        assert_eq!(s.get(RmField::TdcValue), None, "-1 is not available");
        let mut raw = [0.0; RmField::COUNT];
        raw[0] = f64::NAN;
        raw[1] = -5.0;
        raw[8] = 12.0;
        raw[9] = f64::INFINITY;
        raw[11] = 1e30;
        raw[12] = 1e300;
        raw[13] = -1e300;
        let g = RmSample::from_raw(5000, &raw);
        assert_eq!(g.cores, MAX_CORES);
        for (f, want) in [
            (RmField::Temperature, None),
            (RmField::PptValue, Some(-5.0)),
            (RmField::PeakCoreVoltage, Some(12.0)),
            (RmField::AvgCoreVoltage, None),
            (RmField::PeakSpeed, Some(1e30)),
            (RmField::VddPower, Some(f32::MAX)),
            (RmField::SocPower, Some(f32::MIN)),
        ] {
            assert_eq!(g.get(f), want, "{f:?}");
        }
        assert_eq!(g.get(RmField::PptLimit), Some(0.0));
    }

    /// DEC-125 at the broker boundary: a finite value outside its physical range crosses the wire as read (both
    /// ways), a non-finite one is refused by the encoder and the decoder.
    #[test]
    fn finite_values_outside_their_range_cross_the_wire_and_non_finite_ones_do_not() {
        let mut raw = [0.0; RmField::COUNT];
        raw[0] = 400.0;
        let rm = Record {
            source: Source::Rmsdk,
            seq: 1,
            qpc: 2,
            body: Body::Sample(RmSample::from_raw(4, &raw)),
        };
        let mut b = BoardSample::new(BoardGroup::SuperIoVoltage, &[]);
        b.values[0] = Some(49.14);
        b.values[1] = Some(-3.0);
        let board = Record {
            source: Source::Pawnio,
            seq: 3,
            qpc: 4,
            body: Body::Board(Box::new(b)),
        };
        for r in [rm, board] {
            let bytes = r.encode().unwrap();
            assert_eq!(Record::decode(&bytes).unwrap(), r);
        }
        let sample = records()[3].encode().unwrap();
        let board = records()[4].encode().unwrap();
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut bytes = sample;
            bytes[SAMPLE_VALUES..SAMPLE_VALUES + 4].copy_from_slice(&bad.to_le_bytes());
            assert_eq!(
                Record::decode(&bytes),
                Err(DecodeError::Invalid("sample value not finite")),
                "sample {bad}"
            );
            let mut bytes = board;
            bytes[board_value_at(0)..board_value_at(0) + 4].copy_from_slice(&bad.to_le_bytes());
            assert_eq!(
                Record::decode(&bytes),
                Err(DecodeError::Invalid("board value not finite")),
                "board {bad}"
            );
        }
    }

    /// Every rule of the module documentation, one corruption each.
    #[test]
    fn malformed_records_are_refused() {
        let sample = records()[3].encode().unwrap();
        let status = records()[1].encode().unwrap();
        let ack = records()[0].encode().unwrap();
        let cases: Vec<(&str, [u8; RECORD_LEN], usize, u8)> = vec![
            ("magic", sample, 0, b'X'),
            ("kind", sample, 4, 9),
            ("source", sample, 5, 7),
            ("reserved header", sample, 6, 1),
            ("mask bit beyond the fields", sample, HEADER_LEN + 2, 1),
            ("core count", sample, HEADER_LEN + 5, 0xff),
            ("reserved before values", sample, HEADER_LEN + 6, 1),
            ("absent value not zero", sample, SAMPLE_VALUES + 4 * 3, 1),
            ("value not finite", sample, SAMPLE_VALUES + 3, 0x7f),
            ("tail", sample, RECORD_LEN - 1, 1),
            ("state", status, HEADER_LEN, 9),
            ("reason", status, HEADER_LEN + 2, 200),
            ("detail byte", status, STATUS_DETAIL, 0x07),
            (
                "detail after its end",
                status,
                STATUS_DETAIL + DETAIL_LEN - 1,
                b'a',
            ),
            ("status tail", status, RECORD_LEN - 1, 1),
            ("ack from a source", ack, 5, 1),
            ("ack tail", ack, RECORD_LEN - 1, 1),
        ];
        for (what, mut bytes, at, value) in cases {
            bytes[at] = value;
            // Each corruption breaks one rule only, and the refusal names it.
            let refusal = match what {
                "magic" => DecodeError::Invalid("record magic"),
                "kind" => DecodeError::UnknownTag {
                    what: "record kind",
                    tag: 9,
                },
                "source" => DecodeError::UnknownTag {
                    what: "record source",
                    tag: 7,
                },
                "reserved header" => DecodeError::Invalid("record reserved bytes"),
                "mask bit beyond the fields" => DecodeError::Invalid("sample field mask"),
                "core count" => DecodeError::Invalid("sample core count"),
                "reserved before values" | "tail" => DecodeError::Invalid("sample reserved bytes"),
                "absent value not zero" => {
                    DecodeError::Invalid("an absent sample value is not zero")
                }
                "value not finite" => DecodeError::Invalid("sample value not finite"),
                "state" => DecodeError::UnknownTag {
                    what: "status state",
                    tag: 9,
                },
                "reason" => DecodeError::UnknownTag {
                    what: "status reason",
                    tag: 200,
                },
                "detail byte" | "detail after its end" => DecodeError::Invalid("status detail"),
                "status tail" => DecodeError::Invalid("status reserved bytes"),
                "ack from a source" | "ack tail" => DecodeError::Invalid("hello ack"),
                other => panic!("no refusal is named for {other}"),
            };
            assert_eq!(Record::decode(&bytes), Err(refusal), "{what}");
        }
        let board = records()[4].encode().unwrap();
        let contended = records()[5].encode().unwrap();
        let board_cases: Vec<(&str, [u8; RECORD_LEN], usize, u8)> = vec![
            ("group", board, HEADER_LEN, 0),
            ("unknown group", board, HEADER_LEN, 10),
            ("flags", board, BOARD_FLAGS, 2),
            ("reserved", board, BOARD_FLAGS + 1, 1),
            ("mask beyond the capacity", board, BOARD_MASK + 1, 0x02),
            ("absent value not zero", board, board_value_at(2), 1),
            ("contended with a value", contended, BOARD_MASK, 1),
            ("board from rmsdk", board, 5, 1),
            ("board from the broker", board, 5, 0),
        ];
        for (what, mut bytes, at, value) in board_cases {
            bytes[at] = value;
            let refusal = match what {
                "group" => DecodeError::UnknownTag {
                    what: "board group",
                    tag: 0,
                },
                "unknown group" => DecodeError::UnknownTag {
                    what: "board group",
                    tag: 10,
                },
                "flags" => DecodeError::Invalid("board sample flags"),
                "reserved" => DecodeError::Invalid("board sample reserved bytes"),
                "mask beyond the capacity" | "contended with a value" => {
                    DecodeError::Invalid("board sample mask")
                }
                "absent value not zero" => {
                    DecodeError::Invalid("an absent board value is not zero")
                }
                "board from rmsdk" | "board from the broker" => {
                    DecodeError::Invalid("a board sample comes from the pawnio source")
                }
                other => panic!("no refusal is named for {other}"),
            };
            assert_eq!(Record::decode(&bytes), Err(refusal), "{what}");
        }
        // A Running status with a reason, an Unavailable one without.
        let mut bytes = records()[2].encode().unwrap();
        bytes[HEADER_LEN + 2] = 12;
        assert!(Record::decode(&bytes).is_err());
        let mut bytes = status;
        bytes[HEADER_LEN + 2] = 0;
        assert!(Record::decode(&bytes).is_err());
        assert!(Record::decode(&sample[..RECORD_LEN - 1]).is_err());
        let mut long = sample.to_vec();
        long.push(0);
        assert!(Record::decode(&long).is_err());
        // A sample from the broker, a status from the broker.
        let mut bytes = sample;
        bytes[5] = 0;
        assert!(Record::decode(&bytes).is_err());
        let mut bytes = status;
        bytes[5] = 0;
        assert!(Record::decode(&bytes).is_err());
    }

    #[test]
    fn malformed_hellos_and_commands_are_refused() {
        let hello = Hello::new("0.1.0+abc").encode().unwrap();
        for (at, value) in [(0, b'x'), (8, b' '), (8, 0), (20, b'z'), (8, 0x80)] {
            let mut bytes = hello;
            bytes[at] = value;
            let refusal = if at == 0 {
                DecodeError::Invalid("hello magic")
            } else {
                DecodeError::Invalid("hello build id")
            };
            assert_eq!(Hello::decode(&bytes), Err(refusal), "{at} {value}");
        }
        assert!(Hello::decode(&hello[..HELLO_LEN - 1]).is_err());
        assert!(Hello::new("").encode().is_err());
        assert!(Hello::new("a b").encode().is_err());
        assert!(Hello::new(&"x".repeat(65)).encode().is_err());
        assert!(Hello::new(&"x".repeat(64)).encode().is_ok());
        let resume = Command::Resume.encode();
        for (at, value) in [(0, b'x'), (4, 3), (8, 1), (15, 1)] {
            let mut bytes = resume;
            bytes[at] = value;
            let refusal = if at == 4 {
                DecodeError::UnknownTag {
                    what: "command",
                    tag: 3,
                }
            } else {
                DecodeError::Invalid("command")
            };
            assert_eq!(Command::decode(&bytes), Err(refusal), "{at}");
        }
    }

    #[test]
    fn encoders_refuse_what_decoders_refuse() {
        let mut r = records()[1].clone();
        if let Body::Status(s) = &mut r.body {
            s.detail = "x".repeat(DETAIL_LEN + 1);
        }
        assert!(r.encode().is_err());
        let mut r = records()[2].clone();
        r.body = Body::Status(Status::new(
            State::Running,
            Some(ReasonCode::Transient),
            0,
            "",
        ));
        assert!(r.encode().is_err());
        let mut r = records()[3].clone();
        r.source = Source::Broker;
        assert!(r.encode().is_err());
        let mut s = sample();
        s.values[0] = Some(f32::INFINITY);
        let r = Record {
            source: Source::Rmsdk,
            seq: 0,
            qpc: 0,
            body: Body::Sample(s),
        };
        assert!(r.encode().is_err());
        let mut b = records()[4].clone();
        b.source = Source::Rmsdk;
        assert_eq!(
            b.encode(),
            Err(EncodeError::Invalid(
                "a board sample comes from the pawnio source"
            )),
            "a board sample from rmsdk"
        );
        let mut over = BoardSample::new(BoardGroup::DimmTemperature, &[]);
        over.values[8] = Some(30.0);
        let mut contended = BoardSample::contended(BoardGroup::CpuTemperature);
        contended.values[0] = Some(30.0);
        let mut not_finite = board();
        not_finite.values[0] = Some(f32::NAN);
        for body in [over, contended, not_finite] {
            let r = Record {
                source: Source::Pawnio,
                seq: 0,
                qpc: 0,
                body: Body::Board(Box::new(body)),
            };
            assert_eq!(
                r.encode(),
                Err(EncodeError::Invalid("board sample value")),
                "{r:?}"
            );
        }
        assert_eq!(
            Status::new(
                State::Starting,
                None,
                0,
                &format!("a\u{e9}{}", "b".repeat(80))
            )
            .detail,
            format!("a?{}", "b".repeat(62))
        );
    }

    /// Arbitrary bytes never panic a decoder, and whatever decodes re-encodes to the same bytes.
    #[test]
    fn decoders_survive_arbitrary_bytes_and_are_canonical() {
        let seeds: Vec<[u8; RECORD_LEN]> = records().iter().map(|r| r.encode().unwrap()).collect();
        check("broker-records", 20_000, |rng, _| {
            let mut bytes = seeds[rng.below(seeds.len() as u64) as usize];
            for _ in 0..=rng.below(4) {
                let at = rng.below(RECORD_LEN as u64) as usize;
                bytes[at] = rng.bytes(1)[0];
            }
            if let Ok(r) = Record::decode(&bytes) {
                let again = r.encode().map_err(|e| e.to_string())?;
                if again != bytes {
                    return Err(format!("not canonical: {r:?}"));
                }
            }
            let n = rng.below(200) as usize;
            let junk = rng.bytes(n);
            let _ = Record::decode(&junk);
            let _ = Hello::decode(&junk);
            let _ = Command::decode(&junk);
            Ok(())
        });
    }

    /// The valid seeds of the structured campaign, per parser.
    fn record_seeds() -> Vec<Vec<u8>> {
        let mut all = records();
        let mut full = [0.0; RmField::COUNT];
        for (i, v) in full.iter_mut().enumerate() {
            *v = 1.0 + i as f64;
        }
        all.push(Record {
            source: Source::Rmsdk,
            seq: 1,
            qpc: 2,
            body: Body::Sample(RmSample::from_raw(u32::from(MAX_CORES), &full)),
        });
        all.push(Record {
            source: Source::Rmsdk,
            seq: 3,
            qpc: 4,
            body: Body::Status(Status::new(
                State::Disabled,
                Some(ReasonCode::UnexpectedSideEffect),
                u32::MAX,
                &"~".repeat(DETAIL_LEN),
            )),
        });
        all.push(Record {
            source: Source::Rmsdk,
            seq: 5,
            qpc: 6,
            body: Body::Status(Status::new(State::Starting, None, 0, "x")),
        });
        for group in BoardGroup::ALL {
            let values: Vec<Option<f32>> = (0..BOARD_VALUES)
                .map(|i| Some(-1000.0 + 2000.0 * i as f32 / BOARD_VALUES as f32))
                .collect();
            all.push(Record {
                source: Source::Pawnio,
                seq: 7,
                qpc: 8,
                body: Body::Board(Box::new(BoardSample::new(group, &values))),
            });
        }
        all.push(Record {
            source: Source::Pawnio,
            seq: 9,
            qpc: 10,
            body: Body::Status(Status::new(
                State::Unavailable,
                Some(ReasonCode::Contended),
                0,
                "x",
            )),
        });
        all.iter().map(|r| r.encode().unwrap().to_vec()).collect()
    }

    fn hello_seeds() -> Vec<Vec<u8>> {
        ["0.1.0", "0.1.0+abc", &"z".repeat(MAX_BUILD_ID), "!"]
            .iter()
            .map(|b| Hello::new(b).encode().unwrap().to_vec())
            .collect()
    }

    fn command_seeds() -> Vec<Vec<u8>> {
        [Command::Resume, Command::Stop]
            .iter()
            .map(|c| c.encode().to_vec())
            .collect()
    }

    /// One structured mutation of a valid message (SG3B-F06): bit flips, a field set to an edge value (an
    /// aligned 1, 2, 4 or 8-byte window: zero, all ones, one, the signed extremes, a float edge, a printable-text
    /// boundary), a changed length, or the seed itself.
    fn mutate(rng: &mut perfy_testkit::Rng, seed: &[u8]) -> Vec<u8> {
        let mut bytes = seed.to_vec();
        let len = bytes.len() as u64;
        match rng.below(8) {
            0 => {}
            1 | 2 => {
                for _ in 0..=rng.below(4) {
                    let at = rng.below(len) as usize;
                    bytes[at] ^= 1 << rng.below(8);
                }
            }
            3..=5 => {
                let width = [1usize, 2, 4, 8][rng.below(4) as usize];
                let slots = len.checked_div(width as u64).unwrap_or(1);
                let at = (rng.below(slots) as usize).saturating_mul(width);
                let edge: [u8; 8] = match rng.below(9) {
                    0 => [0; 8],
                    1 => [0xff; 8],
                    2 => 1u64.to_le_bytes(),
                    3 => i64::MAX.to_le_bytes(),
                    4 => i64::MIN.to_le_bytes(),
                    5 => [
                        f32::NAN,
                        f32::INFINITY,
                        -1.0,
                        f32::MAX,
                        -0.0,
                        f32::MIN_POSITIVE,
                    ][rng.below(6) as usize]
                        .to_le_bytes()
                        .repeat(2)
                        .try_into()
                        .unwrap(),
                    6 => [[0x1f, 0x20, 0x7e, 0x7f, 0x80][rng.below(5) as usize]; 8],
                    7 => (rng.below(256) | 0x100).to_le_bytes(),
                    _ => rng.bytes(8).try_into().unwrap(),
                };
                bytes[at..at.saturating_add(width)].copy_from_slice(&edge[..width]);
            }
            6 => bytes.truncate(rng.below(len) as usize),
            _ => {
                let extra = rng.below(8).saturating_add(1) as usize;
                bytes.extend(rng.bytes(extra));
            }
        }
        bytes
    }

    /// Random strings of the campaign: 0 to 2 records long.
    const JUNK_MAX: u64 = 2 * RECORD_LEN as u64;

    /// What a campaign reached for one parser: decoded inputs and the distinct refusals.
    #[derive(Default)]
    struct Reach {
        decoded: u64,
        refusals: std::collections::BTreeSet<String>,
    }

    impl Reach {
        fn note<T>(&mut self, r: &Result<T, DecodeError>) {
            match r {
                Ok(_) => self.decoded = self.decoded.saturating_add(1),
                Err(DecodeError::UnknownTag { what, .. }) => {
                    self.refusals.insert(format!("tag {what}"));
                }
                Err(DecodeError::Invalid(what)) => {
                    self.refusals.insert((*what).to_owned());
                }
                Err(other) => {
                    self.refusals.insert(format!("{other:?}"));
                }
            }
        }
    }

    /// `cases` structured mutations per parser (`Record`, `Hello`, `Command`) plus random bytes: no decoder
    /// panics and whatever decodes re-encodes to the same bytes. Returns what each parser reached.
    fn structured_campaign(name: &str, cases: u64) -> [Reach; 3] {
        let (records, hellos, commands) = (record_seeds(), hello_seeds(), command_seeds());
        let mut reach: [Reach; 3] = Default::default();
        let pick = |rng: &mut perfy_testkit::Rng, seeds: &[Vec<u8>]| -> Vec<u8> {
            let i = rng.below(seeds.len() as u64) as usize;
            seeds[i].clone()
        };
        check(name, cases, |rng, _| {
            let seed = pick(rng, &records);
            let bytes = mutate(rng, &seed);
            let r = Record::decode(&bytes);
            reach[0].note(&r);
            if let Ok(r) = r
                && r.encode().map_err(|e| e.to_string())?.as_slice() != bytes.as_slice()
            {
                return Err(format!("record not canonical: {r:?}"));
            }
            let seed = pick(rng, &hellos);
            let bytes = mutate(rng, &seed);
            let h = Hello::decode(&bytes);
            reach[1].note(&h);
            if let Ok(h) = h
                && h.encode().map_err(|e| e.to_string())?.as_slice() != bytes.as_slice()
            {
                return Err(format!("hello not canonical: {h:?}"));
            }
            let seed = pick(rng, &commands);
            let bytes = mutate(rng, &seed);
            let c = Command::decode(&bytes);
            reach[2].note(&c);
            if let Ok(c) = c
                && c.encode().as_slice() != bytes.as_slice()
            {
                return Err(format!("command not canonical: {c:?}"));
            }
            let n = rng.below(JUNK_MAX) as usize;
            let junk = rng.bytes(n);
            let _ = Record::decode(&junk);
            let _ = Hello::decode(&junk);
            let _ = Command::decode(&junk);
            Ok(())
        });
        reach
    }

    /// The share of mutated inputs that decode, and the refusals reached past the magic and the length,
    /// prove that a campaign exercised the bodies (SG3B-F06, BC-21: 10^6 random strings almost never got past
    /// the magic). Asserted only on a whole campaign (BC-3412: one replayed case decodes one input per
    /// parser).
    fn assert_reached_the_bodies(reach: &[Reach; 3], cases: u64) {
        if !perfy_testkit::prop::whole_campaigns() {
            return;
        }
        for (i, (name, min_refusals)) in [("record", 15), ("hello", 3), ("command", 3)]
            .into_iter()
            .enumerate()
        {
            let r = &reach[i];
            eprintln!(
                "{name}: {} of {cases} mutated inputs decoded; refusals reached: {:?}",
                r.decoded, r.refusals
            );
            assert!(
                r.decoded.saturating_mul(20) >= cases,
                "{name}: only {} of {cases} mutated inputs decoded",
                r.decoded
            );
            assert!(
                r.refusals.len() >= min_refusals,
                "{name}: refusals reached {:?}",
                r.refusals
            );
        }
    }

    /// The default-tier structured campaign (10^5 cases per parser).
    #[test]
    fn decoders_survive_structured_mutations_and_reach_the_bodies() {
        let reach = structured_campaign("broker-mutations", 100_000);
        assert_reached_the_bodies(&reach, 100_000);
    }

    /// The slow-tier campaign of ipc.md §2.2: 10^6 structured mutations per parser, plus 10^6 random strings.
    #[test]
    fn slow_broker_decoder_campaign() {
        let reach = structured_campaign("broker-campaign", 1_000_000);
        assert_reached_the_bodies(&reach, 1_000_000);
    }
}
