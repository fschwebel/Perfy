//! Message set v7 of the agent pipe (docs/design/ipc.md §7), also used by console hosts (`--agent-pipe`).
//! Version 2 adds the cooler messages (M9.9) and changes the layout of `Foreground`: the foreground process's
//! PID and CreateTime travel with its image name (M8.18). Version 3 adds `GameListed` (X3D-PLACEMENT, tag 0x2A):
//! whether Windows lists the foreground process's image as a game; the earlier layouts are unchanged. Version 4 adds
//! `WslConfig` and `Displays` (items 222, 223), version 5 `GameBar` (item 395, tag 0x2D): whether the Xbox Game Bar is
//! installed for the agent's user, version 6 `ForegroundRefresh` (item 406, tag 0x2E): the refresh rate Windows runs
//! the display that shows the foreground window at, version 7 `ForegroundDisplay` (item 466, tag 0x2F): which display
//! of the inventory's list shows it. An agent and a collector of different versions refuse each other at the `Hello`.
//!
//! The handshake reuses the frozen layouts of the UI message set (ipc.md §2.3): the agent's first message is
//! the UI `Hello` (tag 0x01, `req_id`, `Hello` with client kind 3), and the collector answers with the UI
//! `HelloAck` reply (tag 0x81, the same `req_id`) or the UI `Error` (tag 0xFF). After that, agent messages
//! carry no request id: the agent sends data and the collector answers nothing but `Configure`, `Shutdown` or
//! an `Error` that ends the connection.
//!
//! Agent tags are `0x20..=0x2F` (the cooler messages `0x28` and `0x29` since protocol 2, M9.9, `GameListed`
//! `0x2A` since protocol 3, `WslConfig` and `Displays` `0x2B` and `0x2C` since protocol 4, `GameBar` `0x2D` since
//! protocol 5, `ForegroundRefresh` `0x2E` since protocol 6, `ForegroundDisplay` `0x2F` since protocol 7),
//! collector tags `0xA0..=0xA1`, so a message sent in the wrong direction is refused as an unknown tag. Everything
//! the agent sends is untrusted input (ipc.md §7.3): the decoders enforce the caps and the canonical form; the
//! collector also checks the meaning (known GPUs, declared metrics, physical ranges, rates).
//!
//! GPU metrics are a closed, compiled-in enum ([`AgentMetric`]) mapped to the metric catalogue, so an agent
//! can never add a free-form metric name. Values travel in SI units (the agent converts ADLX units).

use crate::codec::{
    DecodeError, EncodeError, Reader, Wire, Writer, decode_list, decode_text, encode_list,
    encode_text, from_bytes, to_bytes, wire_enum, wire_struct,
};
use crate::frame::{frame, unframe};
use crate::ui::{ErrorReply, Hello, HelloAck};
use perfy_model::identity::EntityKey;
use perfy_model::status::{ReasonCode, SourceStatus};
use std::fmt;

/// Protocol version of the agent pipe in this build; the agent's `Hello` must carry it exactly (2: the cooler
/// messages, M9.9, and the foreground's PID and CreateTime, M8.18; 3: `GameListed`, X3D-PLACEMENT; 4: `WslConfig` and `Displays`,
/// item 222; 5: `GameBar`, item 395; 6: `ForegroundRefresh`, item 406; 7: `ForegroundDisplay`, item 466).
pub const PROTO_VERSION: u32 = 7;

/// Largest payload of an agent message (agent to collector).
pub const MAX_AGENT_PAYLOAD: usize = 16 * 1024;
/// Largest payload of a collector message (collector to agent).
pub const MAX_COLLECTOR_PAYLOAD: usize = 4 * 1024;
/// Most GPUs one agent declares.
pub const MAX_GPUS: usize = 8;
/// Most series (GPU and metric pairs) one agent may write (ipc.md §7.3).
pub const MAX_SERIES: usize = 256;
/// Longest GPU PnP instance id in bytes.
pub const MAX_INSTANCE: usize = 200;
/// Longest image name in bytes (a file name, never a path: DEC-80).
pub const MAX_IMAGE_NAME: usize = 260;
/// Most volumes in a BitLocker report (drive letters A to Z).
pub const MAX_VOLUMES: usize = 26;
/// Shortest and longest GPU sampling interval the collector may configure, in ms (ADLX's range, M0b.6).
pub const GPU_INTERVAL_MS: (u16, u16) = (250, 5000);

/// Tags of the handshake, frozen with the UI message set.
const TAG_HELLO: u8 = 0x01;
const TAG_HELLO_ACK: u8 = 0x81;
const TAG_ERROR: u8 = 0xFF;

const TAG_HEARTBEAT: u8 = 0x20;
const TAG_GPUS: u8 = 0x21;
const TAG_SAMPLES: u8 = 0x22;
const TAG_FOREGROUND: u8 = 0x23;
const TAG_INPUT_IDLE: u8 = 0x24;
const TAG_GAME_MODE: u8 = 0x25;
const TAG_BITLOCKER: u8 = 0x26;
const TAG_GPU_STATUS: u8 = 0x27;
const TAG_COOLER: u8 = 0x28;
const TAG_COOLER_STATUS: u8 = 0x29;
const TAG_GAME_LISTED: u8 = 0x2A;
const TAG_WSL_CONFIG: u8 = 0x2B;
const TAG_DISPLAYS: u8 = 0x2C;
const TAG_GAME_BAR: u8 = 0x2D;
const TAG_FOREGROUND_REFRESH: u8 = 0x2E;
const TAG_FOREGROUND_DISPLAY: u8 = 0x2F;
/// Most connected displays one `Displays` report lists (item 223).
pub const MAX_DISPLAYS: usize = 16;
/// The highest index a `ForegroundDisplay` carries (item 466): that of the last of [`MAX_DISPLAYS`] displays.
pub const MAX_DISPLAY_INDEX: u8 = 15;
/// Longest monitor instance id, bytes.
pub const MAX_MONITOR_ID: usize = 200;

const TAG_CONFIGURE: u8 = 0xA0;
const TAG_SHUTDOWN: u8 = 0xA1;

wire_enum! {
    /// A GPU metric the agent may report (append-only codes). Each maps to one catalogue metric
    /// ([`AgentMetric::metric`]) of source `adlx`, `adl` or `nvml` ([`AgentMetric::source`]) and a physical range
    /// in SI units ([`AgentMetric::range`]). The NVIDIA metrics (CP.1, codes 13-26) have codes of their own, so
    /// their series carry source `nvml`.
    pub enum AgentMetric: u16, "agent metric" {
        /// ADLX `GPUUsage`, as a ratio 0-1.
        Usage = 1,
        /// ADLX `GPUClockSpeed`, Hz.
        Clock = 2,
        /// ADLX `GPUVRAMClockSpeed`, Hz.
        MemoryClock = 3,
        /// ADLX `GPUTemperature` (edge), °C.
        Temperature = 4,
        /// ADLX `GPUHotspotTemperature`, °C.
        HotspotTemperature = 5,
        /// ADLX `GPUMemoryTemperature`, °C.
        MemoryTemperature = 6,
        /// ADLX `GPUTotalBoardPower`, W.
        BoardPower = 7,
        /// ADLX `GPUFanSpeed`, rpm.
        FanSpeed = 8,
        /// ADLX `GPUFanDuty`, as a ratio 0-1.
        FanDuty = 9,
        /// ADLX `GPUVRAM` (used), bytes (ADLX "MB" is MiB, M0b.6).
        VramUsed = 10,
        /// ADLX `GPUVoltage`, V.
        Voltage = 11,
        /// ADL PMLog `INFO_ACTIVITY_MEM` (memory controller activity), as a ratio 0-1 (M4a.7).
        MemoryActivity = 12,
        /// NVML utilisation `gpu` (a kernel running), as a ratio 0-1 (CP.1).
        NvmlUsage = 13,
        /// NVML utilisation `memory` (device memory read or written), as a ratio 0-1.
        NvmlMemoryActivity = 14,
        /// NVML graphics clock, Hz.
        NvmlClock = 15,
        /// NVML memory clock, Hz.
        NvmlMemoryClock = 16,
        /// NVML GPU die temperature, °C.
        NvmlTemperature = 17,
        /// NVML power usage (board), W.
        NvmlBoardPower = 18,
        /// NVML intended fan speed, highest fan, as a ratio of the maximum (NVML: may exceed 1).
        NvmlFanDuty = 19,
        /// NVML memory used, bytes.
        NvmlVramUsed = 20,
        /// NVML performance state, 0 (P0) to 15.
        NvmlPerformanceState = 21,
        /// NVML active clock-event (throttle) reasons, a bit mask (low 32 bits).
        NvmlClockEventReasons = 22,
        /// NVML PCIe transmit throughput, B/s.
        NvmlPcieTx = 23,
        /// NVML PCIe receive throughput, B/s.
        NvmlPcieRx = 24,
        /// NVML current PCIe link generation.
        NvmlPcieGeneration = 25,
        /// NVML current PCIe link width, lanes.
        NvmlPcieWidth = 26,
        /// Board power limit in effect, W (ADLX manual power tuning, converted by the agent; #79).
        PowerLimit = 27,
        /// Hotspot temperature limit, °C (maximum of the ADLX hotspot sensor range; #79).
        HotspotLimit = 28,
        /// NVML highest PCIe link generation this card and the system allow (item 411, G-12).
        NvmlPcieGenerationMax = 29,
        /// NVML widest PCIe link this card and the system allow, lanes (item 411, G-12).
        NvmlPcieWidthMax = 30,
    }
}

impl AgentMetric {
    /// The catalogue metric name (`perfy_model::metrics`, source [`AgentMetric::source`]).
    pub const fn metric(self) -> &'static str {
        match self {
            AgentMetric::Usage => "gpu.util",
            AgentMetric::Clock => "gpu.clock",
            AgentMetric::MemoryClock => "gpu.clock.memory",
            AgentMetric::Temperature => "gpu.temp",
            AgentMetric::HotspotTemperature => "gpu.temp.hotspot",
            AgentMetric::MemoryTemperature => "gpu.temp.memory",
            AgentMetric::BoardPower => "gpu.power.board",
            AgentMetric::FanSpeed => "gpu.fan.speed",
            AgentMetric::FanDuty => "gpu.fan.duty",
            AgentMetric::VramUsed => "gpu.vram.used",
            AgentMetric::Voltage => "gpu.voltage",
            AgentMetric::MemoryActivity => "gpu.util.memory",
            AgentMetric::NvmlUsage => "gpu.util",
            AgentMetric::NvmlMemoryActivity => "gpu.util.memory",
            AgentMetric::NvmlClock => "gpu.clock",
            AgentMetric::NvmlMemoryClock => "gpu.clock.memory",
            AgentMetric::NvmlTemperature => "gpu.temp",
            AgentMetric::NvmlBoardPower => "gpu.power.board",
            AgentMetric::NvmlFanDuty => "gpu.fan.duty",
            AgentMetric::NvmlVramUsed => "gpu.vram.used",
            AgentMetric::NvmlPerformanceState => "gpu.pstate",
            AgentMetric::NvmlClockEventReasons => "gpu.clock.reasons",
            AgentMetric::NvmlPcieTx => "gpu.pcie.tx",
            AgentMetric::NvmlPcieRx => "gpu.pcie.rx",
            AgentMetric::NvmlPcieGeneration => "gpu.pcie.gen",
            AgentMetric::NvmlPcieWidth => "gpu.pcie.width",
            AgentMetric::PowerLimit => "gpu.power.limit",
            AgentMetric::HotspotLimit => "gpu.temp.hotspot.limit",
            AgentMetric::NvmlPcieGenerationMax => "gpu.pcie.gen.max",
            AgentMetric::NvmlPcieWidthMax => "gpu.pcie.width.max",
        }
    }

    /// The catalogue source of the metric: `adl` for the ADL PMLog metric, `nvml` for the NVIDIA ones (CP.1),
    /// `adlx` for the others.
    pub const fn source(self) -> &'static str {
        match self {
            AgentMetric::MemoryActivity => "adl",
            AgentMetric::NvmlUsage
            | AgentMetric::NvmlMemoryActivity
            | AgentMetric::NvmlClock
            | AgentMetric::NvmlMemoryClock
            | AgentMetric::NvmlTemperature
            | AgentMetric::NvmlBoardPower
            | AgentMetric::NvmlFanDuty
            | AgentMetric::NvmlVramUsed
            | AgentMetric::NvmlPerformanceState
            | AgentMetric::NvmlClockEventReasons
            | AgentMetric::NvmlPcieTx
            | AgentMetric::NvmlPcieRx
            | AgentMetric::NvmlPcieGeneration
            | AgentMetric::NvmlPcieWidth
            | AgentMetric::NvmlPcieGenerationMax
            | AgentMetric::NvmlPcieWidthMax => "nvml",
            _ => "adlx",
        }
    }

    /// The physical range `[min, max]` in SI units, as documented for the wire. The collector does not apply it: its
    /// agent hub keeps every finite value, and the assembler flags one outside the catalogue's plausible range
    /// IMPLAUSIBLE (`perfy_model::metrics::plausible_range`, DEC-125). The agent sends every finite value it read,
    /// inside the range or not, except the two limits it derives (codes 27 and 28), which it sends only inside it.
    pub const fn range(self) -> (f64, f64) {
        match self {
            AgentMetric::Usage
            | AgentMetric::FanDuty
            | AgentMetric::MemoryActivity
            | AgentMetric::NvmlUsage
            | AgentMetric::NvmlMemoryActivity => (0.0, 1.0),
            // NVML: "may exceed 100 % in certain cases".
            AgentMetric::NvmlFanDuty => (0.0, 2.0),
            AgentMetric::Clock | AgentMetric::NvmlClock => (0.0, 10e9),
            AgentMetric::MemoryClock | AgentMetric::NvmlMemoryClock => (0.0, 20e9),
            AgentMetric::Temperature
            | AgentMetric::HotspotTemperature
            | AgentMetric::MemoryTemperature
            | AgentMetric::NvmlTemperature => (-40.0, 150.0),
            AgentMetric::HotspotLimit => (50.0, 150.0),
            AgentMetric::BoardPower | AgentMetric::NvmlBoardPower => (0.0, 2000.0),
            // The agent's conversion bound (`perfy_gpu_amd::monitor::power_cap_w`): below 1 W is no limit.
            AgentMetric::PowerLimit => (1.0, 2000.0),
            AgentMetric::FanSpeed => (0.0, 20_000.0),
            AgentMetric::VramUsed | AgentMetric::NvmlVramUsed => (0.0, 1_099_511_627_776.0),
            AgentMetric::Voltage => (0.0, 3.0),
            AgentMetric::NvmlPerformanceState => (0.0, 15.0),
            AgentMetric::NvmlClockEventReasons => (0.0, 4_294_967_295.0),
            // PCIe 6.0 x16 carries about 128 GB/s in each direction.
            AgentMetric::NvmlPcieTx | AgentMetric::NvmlPcieRx => (0.0, 256e9),
            AgentMetric::NvmlPcieGeneration | AgentMetric::NvmlPcieGenerationMax => (1.0, 8.0),
            AgentMetric::NvmlPcieWidth | AgentMetric::NvmlPcieWidthMax => (1.0, 32.0),
        }
    }

    /// Whether `value` lies in [`AgentMetric::range`].
    pub fn in_range(self, value: f64) -> bool {
        let (lo, hi) = self.range();
        value.is_finite() && (lo..=hi).contains(&value)
    }
}

/// Invalid text for an [`ImageName`] or a GPU instance id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidText(pub &'static str);

impl fmt::Display for InvalidText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for InvalidText {}

/// An executable image name such as `cargo.exe` (DEC-80: never a path): 1 to 260 bytes, no path separator
/// (`\`, `/`), no drive or stream colon, no control, bidirectional or invisible format character
/// (`perfy_model::sanitize::needs_escape`, SG3A-F15): a name that needs escaping is never sent or accepted.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImageName(String);

impl ImageName {
    pub fn new(text: &str) -> Result<ImageName, InvalidText> {
        if !(1..=MAX_IMAGE_NAME).contains(&text.len()) {
            return Err(InvalidText("image names are 1 to 260 bytes"));
        }
        if text
            .chars()
            .any(|c| matches!(c, '\\' | '/' | ':') || perfy_model::sanitize::needs_escape(c))
        {
            return Err(InvalidText(
                "an image name is a file name: no path separator, colon, control or invisible character",
            ));
        }
        Ok(ImageName(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Wire for ImageName {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        encode_text(w, &self.0, "image name", MAX_IMAGE_NAME)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let text = decode_text(r, "image name", MAX_IMAGE_NAME)?;
        ImageName::new(&text).map_err(|_| DecodeError::Invalid("image name"))
    }
}

/// A GPU PnP instance id as ADLX `PNPString` gives it (`PCI\VEN_1002&DEV_7550&...\...`), upper case: 1 to 200
/// ASCII bytes that form a valid `gpu/<instance>` entity key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GpuInstance {
    text: String,
    entity: EntityKey,
}

impl GpuInstance {
    pub fn new(text: &str) -> Result<GpuInstance, InvalidText> {
        if !(1..=MAX_INSTANCE).contains(&text.len()) {
            return Err(InvalidText("GPU instance ids are 1 to 200 bytes"));
        }
        if !text.is_ascii() || text != text.to_ascii_uppercase() {
            return Err(InvalidText("GPU instance ids are upper-case ASCII"));
        }
        let entity = EntityKey::gpu(text).map_err(|e| InvalidText(e.0))?;
        Ok(GpuInstance {
            text: text.to_owned(),
            entity,
        })
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The entity key `gpu/<instance>`.
    pub fn entity(&self) -> &EntityKey {
        &self.entity
    }
}

impl Wire for GpuInstance {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        encode_text(w, &self.text, "GPU instance id", MAX_INSTANCE)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let text = decode_text(r, "GPU instance id", MAX_INSTANCE)?;
        GpuInstance::new(&text).map_err(|_| DecodeError::Invalid("GPU instance id"))
    }
}

/// A metric the GPU does not support, and why (for example `NotSupported` from `IsSupported*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unsupported {
    pub metric: AgentMetric,
    pub reason: ReasonCode,
}

wire_struct!(Unsupported {
    metric: plain,
    reason: plain,
});

/// One GPU of the agent's ADLX session: the metrics it will send and the ones it cannot. Both lists are in
/// strictly increasing metric code order and disjoint (the canonical form).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuDecl {
    pub instance: GpuInstance,
    pub supported: Vec<AgentMetric>,
    pub unsupported: Vec<Unsupported>,
}

fn metric_lists_valid(supported: &[AgentMetric], unsupported: &[Unsupported]) -> bool {
    supported.is_sorted_by(|a, b| a.code() < b.code())
        && unsupported.is_sorted_by(|a, b| a.metric.code() < b.metric.code())
        && unsupported.iter().all(|u| !supported.contains(&u.metric))
}

/// Most entries in one metric list: every [`AgentMetric`].
const MAX_METRICS: usize = 64;

impl Wire for GpuDecl {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if !metric_lists_valid(&self.supported, &self.unsupported) {
            return Err(EncodeError::Invalid(
                "metric lists not strictly increasing or not disjoint",
            ));
        }
        self.instance.encode(w)?;
        encode_list(w, &self.supported, "supported metrics", MAX_METRICS)?;
        encode_list(w, &self.unsupported, "unsupported metrics", MAX_METRICS)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let instance = GpuInstance::decode(r)?;
        let supported: Vec<AgentMetric> = decode_list(r, "supported metrics", MAX_METRICS)?;
        let unsupported: Vec<Unsupported> = decode_list(r, "unsupported metrics", MAX_METRICS)?;
        if !metric_lists_valid(&supported, &unsupported) {
            return Err(DecodeError::Invalid(
                "metric lists not strictly increasing or not disjoint",
            ));
        }
        Ok(GpuDecl {
            instance,
            supported,
            unsupported,
        })
    }
}

fn gpus_valid(gpus: &[GpuDecl]) -> bool {
    let series = gpus
        .iter()
        .fold(0usize, |n, g| n.saturating_add(g.supported.len()));
    series <= MAX_SERIES
        && gpus.iter().enumerate().all(|(i, g)| {
            gpus.iter()
                .skip(i.saturating_add(1))
                .all(|o| o.instance != g.instance)
        })
}

/// One GPU value: the GPU's position in the last [`AgentMessage::Gpus`], the metric and the value in SI units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GpuValue {
    pub gpu: u8,
    pub metric: AgentMetric,
    pub value: f64,
}

wire_struct!(GpuValue {
    gpu: plain,
    metric: plain,
    value: plain,
});

/// GPU values read at one moment: the agent's QPC value at the read (QPC is system-wide, so the collector
/// compares it with its own clock), and at most [`MAX_SERIES`] values.
#[derive(Debug, Clone, PartialEq)]
pub struct Samples {
    pub qpc: u64,
    pub values: Vec<GpuValue>,
}

wire_struct!(Samples {
    qpc: plain,
    values: (list "GPU values", MAX_SERIES),
});

/// The foreground window's process (M8.18): its PID and CreateTime (100 ns since 1601), the instance key the
/// collector checks against its own process snapshot, and its image name only (DEC-80: never a path).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForegroundProcess {
    pub pid: u32,
    pub create_time: i64,
    pub image: ImageName,
}

wire_struct!(ForegroundProcess {
    pid: plain,
    create_time: plain,
    image: plain,
});

wire_enum! {
    /// A cooler value the agent may report (M9.9, sensors.md §11; append-only codes): each maps to one catalogue
    /// metric of source `kraken` on `chip/kraken` ([`CoolerMetric::metric`]) and a physical range in SI units.
    pub enum CoolerMetric: u16, "cooler metric" {
        /// Coolant temperature, °C.
        CoolantTemperature = 1,
        /// Pump speed, rpm.
        PumpSpeed = 2,
        /// Pump duty, ratio 0-1.
        PumpDuty = 3,
        /// Radiator fan speed, rpm.
        FanSpeed = 4,
        /// Radiator fan duty, ratio 0-1.
        FanDuty = 5,
    }
}

/// The source name of the cooler series.
pub const COOLER_SOURCE: &str = "kraken";
/// Most values in one cooler message (one per metric).
pub const MAX_COOLER_VALUES: usize = 5;

impl CoolerMetric {
    /// The catalogue metric name (`perfy_model::metrics`, source [`COOLER_SOURCE`]).
    pub const fn metric(self) -> &'static str {
        match self {
            CoolerMetric::CoolantTemperature => "cooler.temp.coolant",
            CoolerMetric::PumpSpeed => "cooler.pump.speed",
            CoolerMetric::PumpDuty => "cooler.pump.duty",
            CoolerMetric::FanSpeed => "cooler.fan.speed",
            CoolerMetric::FanDuty => "cooler.fan.duty",
        }
    }

    /// The physical range `[min, max]` (`perfy_model::board::range`), as documented for the wire. The collector does
    /// not apply it: its agent hub keeps every finite value, and the assembler flags one outside the catalogue's
    /// plausible range IMPLAUSIBLE (DEC-125). The agent sends every finite value the cooler reported, inside the
    /// range or not.
    pub fn range(self) -> (f64, f64) {
        use perfy_model::board::range;
        let (lo, hi) = match self {
            CoolerMetric::CoolantTemperature => range::TEMPERATURE,
            CoolerMetric::PumpSpeed | CoolerMetric::FanSpeed => range::SPEED,
            CoolerMetric::PumpDuty | CoolerMetric::FanDuty => range::DUTY,
        };
        (f64::from(lo), f64::from(hi))
    }

    /// Whether `value` lies in [`CoolerMetric::range`].
    pub fn in_range(self, value: f64) -> bool {
        let (lo, hi) = self.range();
        value.is_finite() && (lo..=hi).contains(&value)
    }
}

/// One cooler value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoolerValue {
    pub metric: CoolerMetric,
    pub value: f64,
}

wire_struct!(CoolerValue {
    metric: plain,
    value: plain,
});

/// The cooler's values read at one moment (the agent's QPC value at the read); each metric at most once.
#[derive(Debug, Clone, PartialEq)]
pub struct CoolerSample {
    pub qpc: u64,
    pub values: Vec<CoolerValue>,
}

wire_struct!(CoolerSample {
    qpc: plain,
    values: (list "cooler values", MAX_COOLER_VALUES),
});

fn cooler_valid(sample: &CoolerSample) -> bool {
    sample.values.iter().enumerate().all(|(i, v)| {
        sample
            .values
            .iter()
            .skip(i.saturating_add(1))
            .all(|o| o.metric != v.metric)
    })
}

wire_enum! {
    /// The per-user Game Mode setting (`HKCU\Software\Microsoft\GameBar` `AutoGameModeEnabled`).
    pub enum GameMode: u8, "game mode" {
        On = 1,
        Off = 2,
    }
}

wire_enum! {
    /// Whether the Xbox Game Bar (package family `Microsoft.XboxGamingOverlay_8wekyb3d8bbwe`) is installed for the
    /// agent's user (item 395), from `GetPackagesByPackageFamily` in the user's session.
    pub enum GameBar: u8, "game bar" {
        /// At least one package of the family is installed for the user.
        Installed = 1,
        /// The query answered with no package of the family.
        NotInstalled = 2,
        /// The query failed or its answer was not plausible.
        Unknown = 3,
    }
}

impl GameBar {
    /// The inventory value of `game_bar`: `present`, `absent` or `unknown` (advisor.md section 3).
    pub fn inventory_value(self) -> &'static str {
        match self {
            GameBar::Installed => "present",
            GameBar::NotInstalled => "absent",
            GameBar::Unknown => "unknown",
        }
    }
}

wire_enum! {
    /// Whether Windows lists an image as a game (`HKCU\System\GameConfigStore\Children`, undocumented, read best
    /// effort by the agent; X3D-PLACEMENT).
    pub enum GameListing: u8, "game listing" {
        /// An entry of the list names the image.
        Yes = 1,
        /// The whole list was read and no entry names it.
        No = 2,
        /// The list is absent, incomplete or did not read.
        Unknown = 3,
    }
}

/// Whether Windows lists the foreground process's image as a game: the process by its PID and CreateTime (the
/// foreground report it belongs to; the collector drops a listing of another process) and the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameListed {
    pub pid: u32,
    pub create_time: i64,
    pub listed: GameListing,
}

wire_struct!(GameListed {
    pid: plain,
    create_time: plain,
    listed: plain,
});

/// The state of the user's `%USERPROFILE%\.wslconfig` (item 222), read by the agent, which runs with the user's
/// profile (the service has none): absent, or the SHA-256 of its bytes (never its content), or why it was not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WslConfig {
    /// Tag 1: no such file.
    Absent,
    /// Tag 2: the SHA-256 of the file's bytes.
    Present([u8; 32]),
    /// Tag 3: larger than the agent reads.
    TooLarge,
    /// Tag 4: something is there and was not read (a folder, a link, a read error).
    Unreadable,
    /// Tag 5: not looked at (no profile folder, or one on a network path).
    NotChecked,
}

impl Wire for WslConfig {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        match self {
            WslConfig::Absent => w.u8(1),
            WslConfig::Present(hash) => {
                w.u8(2);
                w.bytes(hash);
            }
            WslConfig::TooLarge => w.u8(3),
            WslConfig::Unreadable => w.u8(4),
            WslConfig::NotChecked => w.u8(5),
        }
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match r.u8()? {
            1 => WslConfig::Absent,
            2 => {
                let mut hash = [0u8; 32];
                hash.copy_from_slice(r.bytes(32)?);
                WslConfig::Present(hash)
            }
            3 => WslConfig::TooLarge,
            4 => WslConfig::Unreadable,
            5 => WslConfig::NotChecked,
            other => {
                return Err(DecodeError::UnknownTag {
                    what: "WSL configuration state",
                    tag: u64::from(other),
                });
            }
        })
    }
}

impl WslConfig {
    /// The inventory value of `wsl.config`: `absent`, `sha256:<lower-case hex>`, `too large`, `unreadable` or
    /// `not checked` (the values the service writes when it reads the file itself, a console host).
    pub fn inventory_value(&self) -> String {
        match self {
            WslConfig::Absent => "absent".to_owned(),
            WslConfig::Present(hash) => {
                let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
                format!("sha256:{hex}")
            }
            WslConfig::TooLarge => "too large".to_owned(),
            WslConfig::Unreadable => "unreadable".to_owned(),
            WslConfig::NotChecked => "not checked".to_owned(),
        }
    }
}

/// A monitor's device instance id (`DISPLAY\<model>\<instance>`, item 223): 1 to 200 upper-case ASCII bytes, three
/// non-empty parts, the first `DISPLAY`, no control character. The service only matches it against the monitors it
/// enumerates itself; it is never stored.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MonitorId(String);

impl MonitorId {
    pub fn new(text: &str) -> Result<MonitorId, InvalidText> {
        if !(1..=MAX_MONITOR_ID).contains(&text.len()) {
            return Err(InvalidText("monitor instance ids are 1 to 200 bytes"));
        }
        if !text.is_ascii()
            || text != text.to_ascii_uppercase()
            || text.chars().any(|c| c.is_ascii_control())
        {
            return Err(InvalidText(
                "monitor instance ids are upper-case ASCII without control characters",
            ));
        }
        let mut parts = text.split('\\');
        let shaped = parts.next() == Some("DISPLAY")
            && parts.next().is_some_and(|p| !p.is_empty())
            && parts.next().is_some_and(|p| !p.is_empty())
            && parts.next().is_none();
        if !shaped {
            return Err(InvalidText(
                "a monitor instance id is DISPLAY\\<model>\\<instance>",
            ));
        }
        Ok(MonitorId(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Wire for MonitorId {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        encode_text(w, &self.0, "monitor instance id", MAX_MONITOR_ID)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let text = decode_text(r, "monitor instance id", MAX_MONITOR_ID)?;
        MonitorId::new(&text).map_err(|_| DecodeError::Invalid("monitor instance id"))
    }
}

/// How a connected display is attached (item 223), from its display path's output technology.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DisplayConnection {
    /// Tag 1: the laptop's own panel (internal, LVDS, embedded DisplayPort or UDI).
    BuiltIn,
    /// Tag 2.
    Hdmi,
    /// Tag 3: external DisplayPort, also over USB-C.
    DisplayPort,
    /// Tag 4.
    Dvi,
    /// Tag 5: HD15.
    Vga,
    /// Tag 6: Miracast.
    Wireless,
    /// Tag 7: a USB display adapter (indirect display on a wire).
    Usb,
    /// Tag 8: a virtual monitor (indirect display without a device: VR, streaming, remote-desktop tools).
    Virtual,
    /// Tag 9.
    Other,
}

impl DisplayConnection {
    pub const ALL: [DisplayConnection; 9] = [
        DisplayConnection::BuiltIn,
        DisplayConnection::Hdmi,
        DisplayConnection::DisplayPort,
        DisplayConnection::Dvi,
        DisplayConnection::Vga,
        DisplayConnection::Wireless,
        DisplayConnection::Usb,
        DisplayConnection::Virtual,
        DisplayConnection::Other,
    ];

    fn tag(self) -> u8 {
        match self {
            DisplayConnection::BuiltIn => 1,
            DisplayConnection::Hdmi => 2,
            DisplayConnection::DisplayPort => 3,
            DisplayConnection::Dvi => 4,
            DisplayConnection::Vga => 5,
            DisplayConnection::Wireless => 6,
            DisplayConnection::Usb => 7,
            DisplayConnection::Virtual => 8,
            DisplayConnection::Other => 9,
        }
    }

    /// The inventory value of `display.<n>.connection`.
    pub fn inventory_value(self) -> &'static str {
        match self {
            DisplayConnection::BuiltIn => "built-in",
            DisplayConnection::Hdmi => "HDMI",
            DisplayConnection::DisplayPort => "DisplayPort",
            DisplayConnection::Dvi => "DVI",
            DisplayConnection::Vga => "VGA",
            DisplayConnection::Wireless => "wireless",
            DisplayConnection::Usb => "USB",
            DisplayConnection::Virtual => "virtual",
            DisplayConnection::Other => "other",
        }
    }
}

/// One display the desktop is shown on now (item 223), primary first in a `Displays` report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedDisplay {
    /// The monitor's instance id; `None` when the display path names no monitor device.
    pub monitor: Option<MonitorId>,
    pub connection: DisplayConnection,
    pub primary: bool,
}

impl Wire for ConnectedDisplay {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        match &self.monitor {
            None => w.u8(0),
            Some(id) => {
                w.u8(1);
                id.encode(w)?;
            }
        }
        w.u8(self.connection.tag());
        w.u8(u8::from(self.primary));
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let monitor = match r.u8()? {
            0 => None,
            1 => Some(MonitorId::decode(r)?),
            other => {
                return Err(DecodeError::UnknownTag {
                    what: "monitor presence",
                    tag: u64::from(other),
                });
            }
        };
        let tag = r.u8()?;
        let connection = DisplayConnection::ALL
            .into_iter()
            .find(|c| c.tag() == tag)
            .ok_or(DecodeError::UnknownTag {
                what: "display connection",
                tag: u64::from(tag),
            })?;
        let primary = match r.u8()? {
            0 => false,
            1 => true,
            _ => return Err(DecodeError::Invalid("primary is 0 or 1")),
        };
        Ok(ConnectedDisplay {
            monitor,
            connection,
            primary,
        })
    }
}

/// The BitLocker protection state of one volume: the drive letter (`A`-`Z`) and the raw value of the shell
/// property `System.Volume.BitLockerProtection`, or [`Volume::NOT_READ`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Volume {
    pub letter: u8,
    pub protection: u8,
}

impl Volume {
    /// Item 460: the property of this volume could not be read and no earlier value is known (the encoding is
    /// unchanged; the property's defined values are 0 to 8, so the value 255 is reserved for this).
    pub const NOT_READ: u8 = u8::MAX;
}

impl Wire for Volume {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if !self.letter.is_ascii_uppercase() {
            return Err(EncodeError::Invalid("drive letters are A to Z"));
        }
        w.u8(self.letter);
        w.u8(self.protection);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let letter = r.u8()?;
        if !letter.is_ascii_uppercase() {
            return Err(DecodeError::Invalid("drive letters are A to Z"));
        }
        Ok(Volume {
            letter,
            protection: r.u8()?,
        })
    }
}

fn volumes_valid(volumes: &[Volume]) -> bool {
    volumes.is_sorted_by(|a, b| a.letter < b.letter)
}

/// An agent-to-collector message.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentMessage {
    /// The handshake, in the UI layout (tag 0x01, `req_id`, `Hello`); the first message and only then.
    Hello {
        req_id: u64,
        hello: Hello,
    },
    /// Sent at least every [`HEARTBEAT_INTERVAL_S`] seconds when nothing else is.
    Heartbeat,
    /// The GPUs and their metrics (`SeriesRegister`); replaces the previous declaration.
    Gpus(Vec<GpuDecl>),
    /// GPU values of the declared series.
    Samples(Samples),
    /// The foreground window's process; `None` when there is none or it cannot be read.
    Foreground(Option<ForegroundProcess>),
    /// Milliseconds since the last input in the agent's session (`GetLastInputInfo`); the collector keeps only
    /// the derived Interactive flag.
    InputIdle {
        idle_ms: u32,
    },
    GameMode(GameMode),
    /// The protection state of the fixed volumes, in drive-letter order.
    BitLocker(Vec<Volume>),
    /// The status of the agent's GPU source (ADLX): why it does not run, if it does not.
    GpuStatus(SourceStatus),
    /// The cooler's values (M9.9).
    Cooler(CoolerSample),
    /// The status of the agent's cooler source: why it does not run, if it does not.
    CoolerStatus(SourceStatus),
    /// Whether Windows lists the foreground process's image as a game (protocol 3, X3D-PLACEMENT).
    GameListed(GameListed),
    /// The user's `.wslconfig` state (protocol 4, item 222).
    WslConfig(WslConfig),
    /// The displays the desktop is shown on now, primary first (protocol 4, item 223).
    Displays(Vec<ConnectedDisplay>),
    /// Whether the Xbox Game Bar is installed for the agent's user (protocol 5, item 395).
    GameBar(GameBar),
    /// The refresh rate, in hertz, Windows runs the display that shows the foreground window at (protocol 6, item
    /// 406): `None` without a foreground window on a display or when the read failed. The agent sends every read. The
    /// codec carries any finite value; the collector keeps only a plausible rate (`agent_hub`).
    ForegroundRefresh(Option<f64>),
    /// The display that shows the foreground window (protocol 7, item 466), as its index in the inventory's display
    /// list (`display.<index>.*`, [`inventory_index`]): `None` without a foreground window on a display, when the read
    /// failed, or when the window is on a virtual display, on a display beyond the `Displays` report's
    /// [`MAX_DISPLAYS`] or on a source cloned to several displays. The agent sends it with every `ForegroundRefresh`.
    /// At most [`MAX_DISPLAY_INDEX`]: the codec refuses a higher index.
    ForegroundDisplay(Option<u8>),
}

/// The index the inventory gives the display at `position` of a `Displays` report (item 466): its place among the
/// report's displays that are not virtual, as the collector lists them in the inventory's `display.<n>.*`, which
/// leaves virtual monitors out (`perfy_collect::inventory::connected_display_items`). `None` for a virtual display or
/// a position outside the report.
pub fn inventory_index(displays: &[ConnectedDisplay], position: usize) -> Option<u8> {
    let real = |d: &&ConnectedDisplay| d.connection != DisplayConnection::Virtual;
    displays.get(position).filter(real)?;
    let before = displays.get(..position)?.iter().filter(real).count();
    u8::try_from(before)
        .ok()
        .filter(|i| *i <= MAX_DISPLAY_INDEX)
}

/// Seconds between heartbeats of an otherwise silent agent; the collector drops a connection silent for
/// three times as long.
pub const HEARTBEAT_INTERVAL_S: u64 = 5;

impl Wire for AgentMessage {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        match self {
            AgentMessage::Hello { req_id, hello } => {
                w.u8(TAG_HELLO);
                req_id.encode(w)?;
                hello.encode(w)
            }
            AgentMessage::Heartbeat => {
                w.u8(TAG_HEARTBEAT);
                Ok(())
            }
            AgentMessage::Gpus(gpus) => {
                if !gpus_valid(gpus) {
                    return Err(EncodeError::Invalid(
                        "duplicate GPU or more than 256 series",
                    ));
                }
                w.u8(TAG_GPUS);
                encode_list(w, gpus, "GPUs", MAX_GPUS)
            }
            AgentMessage::Samples(samples) => {
                w.u8(TAG_SAMPLES);
                samples.encode(w)
            }
            AgentMessage::Foreground(image) => {
                w.u8(TAG_FOREGROUND);
                image.encode(w)
            }
            AgentMessage::InputIdle { idle_ms } => {
                w.u8(TAG_INPUT_IDLE);
                idle_ms.encode(w)
            }
            AgentMessage::GameMode(mode) => {
                w.u8(TAG_GAME_MODE);
                mode.encode(w)
            }
            AgentMessage::BitLocker(volumes) => {
                if !volumes_valid(volumes) {
                    return Err(EncodeError::Invalid(
                        "volumes not in strictly increasing letter order",
                    ));
                }
                w.u8(TAG_BITLOCKER);
                encode_list(w, volumes, "volumes", MAX_VOLUMES)
            }
            AgentMessage::GpuStatus(status) => {
                w.u8(TAG_GPU_STATUS);
                status.encode(w)
            }
            AgentMessage::Cooler(sample) => {
                if !cooler_valid(sample) {
                    return Err(EncodeError::Invalid("a cooler metric twice"));
                }
                w.u8(TAG_COOLER);
                sample.encode(w)
            }
            AgentMessage::CoolerStatus(status) => {
                w.u8(TAG_COOLER_STATUS);
                status.encode(w)
            }
            AgentMessage::GameListed(listed) => {
                w.u8(TAG_GAME_LISTED);
                listed.encode(w)
            }
            AgentMessage::WslConfig(config) => {
                w.u8(TAG_WSL_CONFIG);
                config.encode(w)
            }
            AgentMessage::Displays(displays) => {
                w.u8(TAG_DISPLAYS);
                encode_list(w, displays, "displays", MAX_DISPLAYS)
            }
            AgentMessage::GameBar(state) => {
                w.u8(TAG_GAME_BAR);
                state.encode(w)
            }
            AgentMessage::ForegroundRefresh(hz) => {
                w.u8(TAG_FOREGROUND_REFRESH);
                hz.encode(w)
            }
            AgentMessage::ForegroundDisplay(index) => {
                if index.is_some_and(|i| i > MAX_DISPLAY_INDEX) {
                    return Err(EncodeError::TooLarge {
                        what: "display index",
                        max: u64::from(MAX_DISPLAY_INDEX),
                    });
                }
                w.u8(TAG_FOREGROUND_DISPLAY);
                index.encode(w)
            }
        }
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tag = r.u8()?;
        Ok(match tag {
            TAG_HELLO => AgentMessage::Hello {
                req_id: u64::decode(r)?,
                hello: Hello::decode(r)?,
            },
            TAG_HEARTBEAT => AgentMessage::Heartbeat,
            TAG_GPUS => {
                let gpus: Vec<GpuDecl> = decode_list(r, "GPUs", MAX_GPUS)?;
                if !gpus_valid(&gpus) {
                    return Err(DecodeError::Invalid(
                        "duplicate GPU or more than 256 series",
                    ));
                }
                AgentMessage::Gpus(gpus)
            }
            TAG_SAMPLES => AgentMessage::Samples(Samples::decode(r)?),
            TAG_FOREGROUND => AgentMessage::Foreground(Option::decode(r)?),
            TAG_INPUT_IDLE => AgentMessage::InputIdle {
                idle_ms: u32::decode(r)?,
            },
            TAG_GAME_MODE => AgentMessage::GameMode(GameMode::decode(r)?),
            TAG_BITLOCKER => {
                let volumes: Vec<Volume> = decode_list(r, "volumes", MAX_VOLUMES)?;
                if !volumes_valid(&volumes) {
                    return Err(DecodeError::Invalid(
                        "volumes not in strictly increasing letter order",
                    ));
                }
                AgentMessage::BitLocker(volumes)
            }
            TAG_GPU_STATUS => AgentMessage::GpuStatus(SourceStatus::decode(r)?),
            TAG_COOLER => {
                let sample = CoolerSample::decode(r)?;
                if !cooler_valid(&sample) {
                    return Err(DecodeError::Invalid("a cooler metric twice"));
                }
                AgentMessage::Cooler(sample)
            }
            TAG_COOLER_STATUS => AgentMessage::CoolerStatus(SourceStatus::decode(r)?),
            TAG_GAME_LISTED => AgentMessage::GameListed(GameListed::decode(r)?),
            TAG_WSL_CONFIG => AgentMessage::WslConfig(WslConfig::decode(r)?),
            TAG_DISPLAYS => AgentMessage::Displays(decode_list(r, "displays", MAX_DISPLAYS)?),
            TAG_GAME_BAR => AgentMessage::GameBar(GameBar::decode(r)?),
            TAG_FOREGROUND_REFRESH => AgentMessage::ForegroundRefresh(Option::decode(r)?),
            TAG_FOREGROUND_DISPLAY => {
                let index: Option<u8> = Option::decode(r)?;
                if index.is_some_and(|i| i > MAX_DISPLAY_INDEX) {
                    return Err(DecodeError::TooLarge {
                        what: "display index",
                        max: u64::from(MAX_DISPLAY_INDEX),
                    });
                }
                AgentMessage::ForegroundDisplay(index)
            }
            other => {
                return Err(DecodeError::UnknownTag {
                    what: "agent message tag",
                    tag: u64::from(other),
                });
            }
        })
    }
}

impl AgentMessage {
    /// Encodes the payload (without the frame prefix); refuses more than [`MAX_AGENT_PAYLOAD`].
    pub fn to_payload(&self) -> Result<Vec<u8>, EncodeError> {
        let bytes = to_bytes(self)?;
        if bytes.len() > MAX_AGENT_PAYLOAD {
            return Err(EncodeError::TooLarge {
                what: "agent message",
                max: MAX_AGENT_PAYLOAD as u64,
            });
        }
        Ok(bytes)
    }

    /// Decodes one payload (without the frame prefix); refuses more than [`MAX_AGENT_PAYLOAD`] and trailing
    /// bytes.
    pub fn from_payload(payload: &[u8]) -> Result<AgentMessage, DecodeError> {
        if payload.len() > MAX_AGENT_PAYLOAD {
            return Err(DecodeError::TooLarge {
                what: "agent message",
                max: MAX_AGENT_PAYLOAD as u64,
            });
        }
        from_bytes(payload)
    }

    /// Encodes a complete frame (prefix and payload).
    pub fn to_frame(&self) -> Result<Vec<u8>, EncodeError> {
        frame(&self.to_payload()?, MAX_AGENT_PAYLOAD)
    }

    /// Decodes a buffer holding exactly one frame.
    pub fn from_frame(bytes: &[u8]) -> Result<AgentMessage, DecodeError> {
        AgentMessage::from_payload(unframe(bytes, MAX_AGENT_PAYLOAD)?)
    }
}

/// Settings the collector sends (ipc.md §7.2: enumerated settings only, never paths or strings).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Configure {
    /// Whether the agent runs its GPU source (`[vendors] adlx = auto`) or not (`off`).
    pub gpu: bool,
    /// The GPU sampling interval in ms: a multiple of 250 within [`GPU_INTERVAL_MS`].
    pub gpu_interval_ms: u16,
}

fn interval_valid(ms: u16) -> bool {
    (GPU_INTERVAL_MS.0..=GPU_INTERVAL_MS.1).contains(&ms) && ms.is_multiple_of(250)
}

impl Wire for Configure {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        if !interval_valid(self.gpu_interval_ms) {
            return Err(EncodeError::Invalid(
                "GPU interval not a multiple of 250 ms in 250-5000",
            ));
        }
        self.gpu.encode(w)?;
        self.gpu_interval_ms.encode(w)
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let gpu = bool::decode(r)?;
        let gpu_interval_ms = u16::decode(r)?;
        if !interval_valid(gpu_interval_ms) {
            return Err(DecodeError::Invalid(
                "GPU interval not a multiple of 250 ms in 250-5000",
            ));
        }
        Ok(Configure {
            gpu,
            gpu_interval_ms,
        })
    }
}

wire_enum! {
    /// Why the collector ends the connection.
    pub enum ShutdownReason: u8, "shutdown reason" {
        /// The collector stops (service stop or restart): the agent reconnects later.
        Stop = 1,
        /// Maintenance (an MSI upgrade or removal): the agent exits.
        Maintenance = 2,
        /// Another agent of the same session connected first: the agent exits.
        Duplicate = 3,
        /// Recording was stopped from Settings (#88, DEC-184): the agent exits, and the next start (the window's
        /// after a restart of recording, or the next sign-in) connects again. A new value, not a new agent protocol:
        /// agent and collector of one build only talk (ipc.md §2.3), and the agent exits on every reason but
        /// `Stop`.
        RecordingStopped = 4,
    }
}

/// A collector-to-agent message.
#[derive(Debug, Clone, PartialEq)]
pub enum CollectorMessage {
    /// The accepted handshake, in the UI layout (tag 0x81, the `Hello`'s `req_id`, `HelloAck`).
    HelloAck {
        req_id: u64,
        ack: HelloAck,
    },
    /// An error in the UI layout (tag 0xFF); the collector closes the connection after it.
    Error(ErrorReply),
    Configure(Configure),
    Shutdown(ShutdownReason),
}

impl Wire for CollectorMessage {
    fn encode(&self, w: &mut Writer) -> Result<(), EncodeError> {
        match self {
            CollectorMessage::HelloAck { req_id, ack } => {
                w.u8(TAG_HELLO_ACK);
                req_id.encode(w)?;
                ack.encode(w)
            }
            CollectorMessage::Error(e) => {
                w.u8(TAG_ERROR);
                e.encode(w)
            }
            CollectorMessage::Configure(c) => {
                w.u8(TAG_CONFIGURE);
                c.encode(w)
            }
            CollectorMessage::Shutdown(reason) => {
                w.u8(TAG_SHUTDOWN);
                reason.encode(w)
            }
        }
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let tag = r.u8()?;
        Ok(match tag {
            TAG_HELLO_ACK => CollectorMessage::HelloAck {
                req_id: u64::decode(r)?,
                ack: HelloAck::decode(r)?,
            },
            TAG_ERROR => CollectorMessage::Error(ErrorReply::decode(r)?),
            TAG_CONFIGURE => CollectorMessage::Configure(Configure::decode(r)?),
            TAG_SHUTDOWN => CollectorMessage::Shutdown(ShutdownReason::decode(r)?),
            other => {
                return Err(DecodeError::UnknownTag {
                    what: "collector message tag",
                    tag: u64::from(other),
                });
            }
        })
    }
}

impl CollectorMessage {
    /// Encodes the payload (without the frame prefix); refuses more than [`MAX_COLLECTOR_PAYLOAD`].
    pub fn to_payload(&self) -> Result<Vec<u8>, EncodeError> {
        let bytes = to_bytes(self)?;
        if bytes.len() > MAX_COLLECTOR_PAYLOAD {
            return Err(EncodeError::TooLarge {
                what: "collector message",
                max: MAX_COLLECTOR_PAYLOAD as u64,
            });
        }
        Ok(bytes)
    }

    /// Decodes one payload (without the frame prefix); refuses more than [`MAX_COLLECTOR_PAYLOAD`] and
    /// trailing bytes.
    pub fn from_payload(payload: &[u8]) -> Result<CollectorMessage, DecodeError> {
        if payload.len() > MAX_COLLECTOR_PAYLOAD {
            return Err(DecodeError::TooLarge {
                what: "collector message",
                max: MAX_COLLECTOR_PAYLOAD as u64,
            });
        }
        from_bytes(payload)
    }

    /// Encodes a complete frame (prefix and payload).
    pub fn to_frame(&self) -> Result<Vec<u8>, EncodeError> {
        frame(&self.to_payload()?, MAX_COLLECTOR_PAYLOAD)
    }

    /// Decodes a buffer holding exactly one frame.
    pub fn from_frame(bytes: &[u8]) -> Result<CollectorMessage, DecodeError> {
        CollectorMessage::from_payload(unframe(bytes, MAX_COLLECTOR_PAYLOAD)?)
    }
}
