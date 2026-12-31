//! What the connected agents sent (ipc.md §7), checked as untrusted input (§7.3), and what the providers and the
//! `Status` reply read from it.
//!
//! - Identity: each agent is registered with the session id and token user SID of its pipe client (never message
//!   fields); one agent per session (a second one is refused while the first is connected).
//! - Only the agent of the active console session counts (`NoAgentInSession` otherwise): its GPU values and its
//!   session values (Interactive flag, Game Mode) are the ones the providers write; data of agents in other
//!   sessions is kept apart and never stored.
//! - `Gpus`: a declared GPU is kept only if its entity is one of the collector's own D3DKMT hardware GPUs (so an
//!   agent cannot create entities); at most 256 series (the decoder's cap).
//! - `Samples`: QPC times never go back and are at most 1 s ahead of the collector's clock; each value must be of a
//!   declared, supported metric of a kept GPU and finite (else counted as rejected); a finite value outside the
//!   metric's physical range is kept, and the assembler flags it IMPLAUSIBLE (DEC-125, T5-F07);
//!   a (GPU, metric) pair twice in one message ends the connection; more than 2 values per series and second are
//!   dropped and counted (rate limit of §7.3; the 64 KiB/s byte limit is the session's).
//! - `InputIdle` is reduced to the Interactive flag when read (input within the last 60 s, analytics.md §2); the raw
//!   idle time is never stored or logged.
//! - `GameListed` (X3D-PLACEMENT) is kept only for the agent's current foreground report (same PID and CreateTime);
//!   a listing of another process is dropped and counted, and a new foreground clears it.
//! - `ForegroundRefresh` (item 406): the refresh rate of the display that shows the foreground window is kept only
//!   inside `perfy_model::metrics::REFRESH_RANGE` (finite, 1 to 10 000 Hz); any other value is dropped and counted as
//!   rejected, and it ends the previous report, as does a report of no rate: the series has no value until the next
//!   plausible report. A report older than [`REFRESH_REPORT_MAX_AGE`] is stale (the agent sends every read).
//! - `ForegroundDisplay` (item 466): the inventory index of the display that shows the foreground window (the decoder
//!   refuses one above `MAX_DISPLAY_INDEX`); a report of none ends the previous one, and a report older than
//!   [`REFRESH_REPORT_MAX_AGE`] is stale, as for the refresh rate it comes with.

use perfy_model::identity::EntityKey;
use perfy_model::status::SourceStatus;
use perfy_wire::agent::{
    AgentMessage, AgentMetric, Configure, ConnectedDisplay, CoolerSample, CoolerValue,
    ForegroundProcess, GameBar, GameListed, GameListing, GameMode, GpuDecl, Samples, Unsupported,
    Volume, WslConfig,
};
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Values per series and second above which samples are dropped (ipc.md §7.3).
pub const MAX_SAMPLES_PER_SERIES_S: u32 = 2;
/// Input within this time makes the session Interactive (analytics.md §2).
pub const INTERACTIVE_WITHIN: Duration = Duration::from_secs(60);
/// An `InputIdle` report older than this is stale (the agent reports every second).
pub const IDLE_REPORT_MAX_AGE: Duration = Duration::from_secs(10);
/// Item 406: a `ForegroundRefresh` report older than this is stale: three of the agent's periodic reads (it reads every
/// 5 s and at each change of the foreground window or its display, and sends every read), so a read that hangs stops
/// the series instead of repeating its last rate.
pub const REFRESH_REPORT_MAX_AGE: Duration = Duration::from_secs(15);
/// How far ahead of the collector's QPC an agent's sample time may be (clock reads on two threads).
pub const MAX_QPC_AHEAD: Duration = Duration::from_secs(1);

/// The connection id of a registered agent.
pub type AgentId = u64;

/// Who an agent is (from its pipe client, never from its messages).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub session: u32,
    pub sid: String,
    pub pid: u32,
}

/// One GPU value the agent read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    pub qpc: u64,
    pub value: f64,
}

/// A declared GPU the collector knows.
#[derive(Debug, Clone, PartialEq)]
pub struct KnownGpu {
    pub entity: EntityKey,
    pub supported: Vec<AgentMetric>,
    pub unsupported: Vec<Unsupported>,
}

#[derive(Debug)]
struct Agent {
    id: AgentId,
    identity: Identity,
    /// Each declared GPU in declaration order; `None` for a GPU the collector does not know.
    gpus: Vec<Option<KnownGpu>>,
    /// Bumped at every `Gpus`, and when a pending declaration's judgement changes `gpus`.
    generation: u64,
    /// The declaration waiting for its judgement, if any.
    pending: Option<Pending>,
    gpu_status: Option<SourceStatus>,
    readings: HashMap<(EntityKey, AgentMetric), Reading>,
    /// Per series: the QPC time its current one-second window started and the values taken in it.
    rate: HashMap<(u8, AgentMetric), (u64, u32)>,
    last_qpc: u64,
    idle: Option<(Instant, u32)>,
    game_mode: Option<GameMode>,
    foreground: Option<ForegroundProcess>,
    /// Whether Windows lists the current foreground image as a game (X3D-PLACEMENT).
    game_listed: Option<GameListed>,
    bitlocker: Option<Vec<Volume>>,
    /// The user's `.wslconfig` state (item 222).
    wsl: Option<WslConfig>,
    /// The displays connected now (item 223).
    displays: Option<Vec<ConnectedDisplay>>,
    /// Whether the Xbox Game Bar is installed for the agent's user (item 395).
    game_bar: Option<GameBar>,
    /// Item 406: when the last `ForegroundRefresh` came and its rate, if plausible.
    refresh: Option<(Instant, Option<f64>)>,
    /// Item 466: when the last `ForegroundDisplay` came and its display index.
    display: Option<(Instant, Option<u8>)>,
    /// The latest finite cooler values (M9.9) and the agent QPC of their read.
    cooler: Option<(u64, Vec<CoolerValue>)>,
    cooler_status: Option<SourceStatus>,
    counters: Counters,
}

/// What an agent's data cost the checks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counters {
    /// Values that are not finite, of an undeclared or unsupported metric, or of an unknown GPU, and refresh rates
    /// outside the plausible range (item 406).
    pub rejected: u64,
    /// Values above the per-series rate.
    pub rate_dropped: u64,
    /// Declared GPUs the collector does not know.
    pub unknown_gpus: u64,
    /// Game listings of another process than the current foreground report (X3D-PLACEMENT).
    pub stale_listings: u64,
}

/// The session values of the active agent, for the `agent` provider.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SessionValues {
    pub interactive: Option<bool>,
    pub game_mode: Option<GameMode>,
    /// Whether Windows lists the current foreground image as a game; `None` without a listing for it.
    pub game_listed: Option<GameListing>,
    /// Item 406: the refresh rate, Hz, of the display that shows the foreground window: a plausible rate of a report
    /// at most [`REFRESH_REPORT_MAX_AGE`] old, else `None`.
    pub refresh_hz: Option<f64>,
    /// Item 466: the display that shows the foreground window, as its index in the inventory's display list
    /// (`display.<index>.*`): the index of a report at most [`REFRESH_REPORT_MAX_AGE`] old, else `None`.
    pub display_index: Option<u8>,
}

/// The facts of the active agent, for the inventory (advisor.md: `game_mode`, `bitlocker.<letter>`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentFacts {
    pub game_mode: Option<GameMode>,
    pub bitlocker: Option<Vec<Volume>>,
    /// The user's `.wslconfig` state (item 222): `wsl.config` in place of the service's `no user profile`.
    pub wsl: Option<WslConfig>,
    /// The displays connected now (item 223): the `display.*` family lists them instead of every monitor the
    /// system knows.
    pub displays: Option<Vec<ConnectedDisplay>>,
    /// Whether the Xbox Game Bar is installed (item 395): `game_bar` (`present`, `absent`, `unknown`).
    pub game_bar: Option<GameBar>,
}

impl AgentFacts {
    /// The inventory families these facts report (N3L-F05): a family the agent has not reported keeps its stored
    /// facts.
    pub fn families(&self) -> Vec<&'static str> {
        let mut families = Vec::new();
        if self.game_mode.is_some() {
            families.push(GAME_MODE);
        }
        if self.bitlocker.is_some() {
            families.push(BITLOCKER);
        }
        if self.wsl.is_some() {
            families.push(WSL);
        }
        if self.displays.as_deref().is_some_and(has_real_display) {
            families.push(DISPLAY);
        }
        if self.game_bar.is_some() {
            families.push(GAME_BAR);
        }
        families
    }
}

/// The active agent's foreground process (M8.18) with the agent's session: the session comes from the agent's
/// pipe client, never from its messages; the PID, CreateTime and image name are the agent's untrusted report,
/// which the collector checks against its own process snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForegroundReport {
    pub session: u32,
    pub pid: u32,
    pub create_time: i64,
    /// Image name only (DEC-80).
    pub image: String,
}

/// Why `register` refused an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// An agent of the same session is connected.
    SessionTaken,
}

/// The QPC clock: current value and frequency (tests pass a fixed clock).
pub type QpcClock = Box<dyn Fn() -> (u64, u64) + Send + Sync>;

/// The settings sent to agents for a configuration: the GPU source follows `[vendors] adlx` (`off` turns it
/// off), at the 1 s default interval.
pub fn configure_for(config: &perfy_model::config::Config) -> Configure {
    Configure {
        gpu: config.vendors.adlx == perfy_model::config::VendorMode::Auto,
        ..DEFAULT_CONFIGURE
    }
}

/// The inventory value of a raw `System.Volume.BitLockerProtection` value *(mapping unverified beyond the values
/// seen on this machine; advisor.md §10 item 6 keeps it open)*: 1 on, 2 off, 3 encrypting, 4 decrypting, 5 suspended,
/// 6 locked, 8 waiting for activation; any other value `code <n>`.
pub fn bitlocker_state(code: u8) -> String {
    match code {
        1 => "on".to_owned(),
        2 => "off".to_owned(),
        3 => "encrypting".to_owned(),
        4 => "decrypting".to_owned(),
        5 => "suspended".to_owned(),
        6 => "locked".to_owned(),
        8 => "waiting_for_activation".to_owned(),
        // Item 460: the agent could not read this volume and knew no earlier value.
        perfy_wire::agent::Volume::NOT_READ => "not known".to_owned(),
        other => format!("code {other}"),
    }
}

/// The inventory snapshot with the agent's facts (advisor.md §3): `game_mode` (`on`, `off`) replaces
/// `not_available.game_mode`, and `bitlocker.<letter>` (lower case, [`bitlocker_state`]) replaces
/// `not_available.bitlocker`, once the console session's agent reported them; `game_bar` (`present`, `absent`,
/// `unknown`, item 395) is added, as the service writes no key for it. Without facts the snapshot is
/// unchanged. [`FactsCarry::merge`], which the inventory thread uses, also keeps the last known facts while the
/// agent is absent.
#[cfg(test)]
pub fn merge_facts(
    snapshot: perfy_model::inventory::Snapshot,
    facts: Option<AgentFacts>,
) -> perfy_model::inventory::Snapshot {
    FactsCarry::default().merge(snapshot, facts)
}

/// The agent's fact families: the inventory key family and whether a key belongs to it.
const GAME_MODE: &str = "game_mode";
const BITLOCKER: &str = "bitlocker";
/// Item 222: the `wsl.config` key, which the service writes as `no user profile` (it runs without one).
const WSL: &str = "wsl";
/// Item 223: the `display.*` family, which the agent's report of the connected displays narrows.
const DISPLAY: &str = "display";
/// Item 395: the `game_bar` key, which only the agent writes (the service has no placeholder for it).
const GAME_BAR: &str = "game_bar";

/// Whether a display report lists a display that is not virtual (an empty report, or one of virtual monitors only,
/// is taken while every monitor is off and says nothing of the PC's displays).
fn has_real_display(displays: &[ConnectedDisplay]) -> bool {
    displays
        .iter()
        .any(|d| d.connection != perfy_wire::agent::DisplayConnection::Virtual)
}

/// Item 448: whether display items hold a monitor's facts (its `display.<n>.edid`, or the `display.<n>.error`
/// of its read). A display the agent reports connected whose monitor the system no longer lists (a monitor in
/// DisplayPort's deep standby leaves Windows' list) has none.
fn describes_a_monitor(items: &[perfy_model::inventory::Item]) -> bool {
    items.iter().any(|i| {
        i.key
            .strip_prefix("display.")
            .and_then(|k| k.split_once('.'))
            .is_some_and(|(n, field)| {
                !n.is_empty()
                    && n.bytes().all(|b| b.is_ascii_digit())
                    && (field == "edid" || field == "error")
            })
    })
}

/// Item 448: whether the service's own display family lists at least one display (`display.count` above 0).
fn lists_a_display(items: &[perfy_model::inventory::Item]) -> bool {
    items
        .iter()
        .any(|i| i.key == "display.count" && i.value != "0")
}

/// The inventory's view of an agent's display report.
fn connected_monitors(
    displays: &[ConnectedDisplay],
) -> Vec<perfy_collect::inventory::ConnectedMonitor> {
    displays
        .iter()
        .map(|d| perfy_collect::inventory::ConnectedMonitor {
            instance_id: d.monitor.as_ref().map(|m| m.as_str().to_owned()),
            connection: d.connection.inventory_value(),
            is_virtual: d.connection == perfy_wire::agent::DisplayConnection::Virtual,
        })
        .collect()
}

fn in_family(key: &str, family: &str) -> bool {
    key == family || key.strip_prefix(family).is_some_and(|k| k.starts_with('.'))
}

/// The agent's facts last merged into a snapshot (LUI-08, BC-313). While the agent is not connected (a restart of
/// the agent or the collector, an upgrade, before the first sign-in), its families keep these values instead of
/// falling back to their `not_available.*` placeholders, so the stored inventory does not record
/// `on -> (absent) -> on` for facts that never changed. Seeded at start from the last stored snapshot; the agent's
/// next report replaces them. Item 448: the display facts also stay while every monitor is off (a desktop is
/// never without a display; a laptop's lid closed is the same case), so a monitor's standby writes no
/// `Display ... removed` and `added` pair; a display listed again replaces them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FactsCarry {
    game_mode: Option<Vec<perfy_model::inventory::Item>>,
    bitlocker: Option<Vec<perfy_model::inventory::Item>>,
    wsl: Option<Vec<perfy_model::inventory::Item>>,
    display: Option<Vec<perfy_model::inventory::Item>>,
    game_bar: Option<Vec<perfy_model::inventory::Item>>,
    /// Item 448: the service's own display family when it last listed a display, used while the agent's is not
    /// known and the service lists none.
    listed_display: Option<Vec<perfy_model::inventory::Item>>,
}

impl FactsCarry {
    /// The agent's families of a stored snapshot (none while it holds their placeholders).
    pub fn from_snapshot(snapshot: &perfy_model::inventory::Snapshot) -> FactsCarry {
        let family = |f: &str| {
            let items: Vec<_> = snapshot
                .items()
                .iter()
                .filter(|i| in_family(&i.key, f))
                .cloned()
                .collect();
            let placeholder = snapshot.get(&format!("not_available.{f}")).is_some();
            (!items.is_empty() && !placeholder).then_some(items)
        };
        // The service's own `wsl.config` (`no user profile`) is not the agent's: it is never carried.
        let wsl = family(WSL).filter(|items| {
            items
                .iter()
                .all(|i| i.value != perfy_collect::inventory::NO_USER_PROFILE)
        });
        // The service's own `display.*` (every monitor it knows) is not the agent's: only a family with the
        // connections the agent reported is carried.
        // Item 448: the service's own list is carried as its last listing of a display.
        let (display, own_display): (Vec<_>, Vec<_>) =
            family(DISPLAY).into_iter().partition(|items| {
                items
                    .iter()
                    .any(|i| i.key.starts_with("display.") && i.key.ends_with(".connection"))
            });
        FactsCarry {
            game_mode: family(GAME_MODE),
            bitlocker: family(BITLOCKER),
            wsl,
            display: display.into_iter().next(),
            game_bar: family(GAME_BAR),
            listed_display: own_display.into_iter().find(|items| lists_a_display(items)),
        }
    }

    /// `snapshot` with the agent's reported facts, or, for a family the agent has not reported, the last known
    /// values; a family never known keeps its placeholder.
    pub fn merge(
        &mut self,
        snapshot: perfy_model::inventory::Snapshot,
        facts: Option<AgentFacts>,
    ) -> perfy_model::inventory::Snapshot {
        self.merge_with(snapshot, facts, perfy_collect::inventory::known_monitors)
    }

    /// [`FactsCarry::merge`] with the monitors the system knows given by `known` (the last inventory read's; no
    /// device read here, as the Advice request path merges too); `None` keeps the service's own display list.
    pub fn merge_with(
        &mut self,
        snapshot: perfy_model::inventory::Snapshot,
        facts: Option<AgentFacts>,
        known: impl FnOnce() -> Option<Vec<perfy_win::display::Monitor>>,
    ) -> perfy_model::inventory::Snapshot {
        use perfy_model::inventory::{Item, Snapshot};
        let facts = facts.unwrap_or_default();
        if let Some(mode) = facts.game_mode {
            let value = match mode {
                GameMode::On => "on",
                GameMode::Off => "off",
            };
            self.game_mode = Some(Item::new(GAME_MODE, value).ok().into_iter().collect());
        }
        if let Some(volumes) = facts.bitlocker {
            // Review R462 (F1) of item 460: a volume the agent could not read keeps the state carried for it (the
            // agent's last value is gone after it reconnects), so a passing failure writes no change; without one
            // it reads "not known".
            let carried = self.bitlocker.take().unwrap_or_default();
            self.bitlocker = Some(
                volumes
                    .iter()
                    .filter_map(|v| {
                        let key =
                            format!("{BITLOCKER}.{}", char::from(v.letter.to_ascii_lowercase()));
                        if v.protection == perfy_wire::agent::Volume::NOT_READ
                            && let Some(known) = carried.iter().find(|i| i.key == key)
                        {
                            return Some(known.clone());
                        }
                        Item::new(&key, &bitlocker_state(v.protection)).ok()
                    })
                    .collect(),
            );
        }
        if let Some(config) = facts.wsl {
            self.wsl = Some(
                Item::new(&format!("{WSL}.config"), &config.inventory_value())
                    .ok()
                    .into_iter()
                    .collect(),
            );
        }
        // Item 223: the connected displays, matched to the monitors the system knows (whose EDID the service reads);
        // when those cannot be read, the service's own family stays. Item 448: a report whose displays match no
        // monitor the system lists (every monitor in standby) says nothing of them: the last facts stay.
        if let Some(displays) = facts.displays.filter(|d| has_real_display(d))
            && let Some(monitors) = known()
            && let Some(items) = perfy_collect::inventory::connected_display_items(
                &connected_monitors(&displays),
                &monitors,
            )
            && (self.display.is_none() || describes_a_monitor(&items))
        {
            self.display = Some(items);
        }
        if let Some(state) = facts.game_bar {
            self.game_bar = Some(
                Item::new(GAME_BAR, state.inventory_value())
                    .ok()
                    .into_iter()
                    .collect(),
            );
        }
        let mut items: Vec<Item> = snapshot.items().to_vec();
        // Item 448: the service's own list, kept while it lists no display.
        let own: Vec<Item> = items
            .iter()
            .filter(|i| in_family(&i.key, DISPLAY))
            .cloned()
            .collect();
        let lists_none = snapshot.get("display.count") == Some("0");
        if lists_a_display(&own) {
            self.listed_display = Some(own);
        }
        let display = self
            .display
            .as_ref()
            .or(self.listed_display.as_ref().filter(|_| lists_none));
        for (family, known) in [
            (GAME_MODE, self.game_mode.as_ref()),
            (BITLOCKER, self.bitlocker.as_ref()),
            (WSL, self.wsl.as_ref()),
            (DISPLAY, display),
            (GAME_BAR, self.game_bar.as_ref()),
        ] {
            if let Some(known) = known {
                let placeholder = format!("not_available.{family}");
                items.retain(|i| i.key != placeholder && !in_family(&i.key, family));
                items.extend(known.iter().cloned());
            }
        }
        let taken_at = snapshot.taken_at;
        Snapshot::new(taken_at, items).unwrap_or(snapshot)
    }
}

/// Called when an agent's facts change (the host triggers an inventory snapshot).
pub type FactsListener = Box<dyn Fn() + Send + Sync>;

/// The shared registry of agents.
pub struct AgentHub {
    inner: Mutex<Inner>,
    facts_listener: Mutex<Option<FactsListener>>,
    console_session: Box<dyn Fn() -> Option<u32> + Send + Sync>,
    known_gpus: KnownGpus,
    /// The last D3DKMT enumeration that succeeded and when one was asked for ([`KNOWN_GPUS_MAX_AGE`]).
    known_cache: Mutex<KnownCache>,
    qpc: QpcClock,
    /// Recording is stopped from Settings (#88, DEC-184): agent connections are told `Shutdown{RecordingStopped}`
    /// ([`crate::ipc`]), so the agent exits and loads no vendor library.
    recording_stopped: std::sync::atomic::AtomicBool,
    /// The wake-up events of the agent sessions, raised after a change of the settings or of the recording switch
    /// (item 255).
    wakers: crate::ipc::wakers::Wakers,
}

/// How long a D3DKMT enumeration answers `Gpus` declarations (SG3A-F03): a declaration costs one enumeration per
/// second at most, whatever the agent sends within its byte budget.
pub const KNOWN_GPUS_MAX_AGE: Duration = Duration::from_secs(1);

/// How long after the first failed or postponed enumeration of an episode the GPUs of the last listing are accepted
/// for now (DEC-241: at most a settle time; review R2 L2 and R2-b findings 1 and 3): the longest settle time
/// (`gpu_settle::CAP`, 60 s), the time of the failing call (`gpu_settle::SLOW_INVENTORY`, 2 s; the settle time
/// starts when it ends) and the hub's next attempt (twice [`KNOWN_GPUS_MAX_AGE`], 2 s): 64 s.
pub const PROVISIONAL_MAX: Duration = perfy_collect::providers::gpu_settle::CAP
    .saturating_add(perfy_collect::providers::gpu_settle::SLOW_INVENTORY)
    .saturating_add(KNOWN_GPUS_MAX_AGE.saturating_mul(2));

/// The hardware GPUs of one D3DKMT enumeration through the settle gate of the collector's D3DKMT calls (sensors.md
/// §5.3, item 261): `None` when a settle time runs and nothing was called.
pub type KnownGpus =
    Box<dyn Fn() -> Option<Result<Vec<EntityKey>, perfy_win::Error>> + Send + Sync>;

/// The known-GPU enumerations of the hub. A failed or postponed one is never kept (BC-784).
#[derive(Debug, Default)]
struct KnownCache {
    /// The GPUs of the last enumeration that succeeded and its QPC time.
    listed: Option<(u64, Vec<EntityKey>)>,
    /// The QPC time of the last enumeration asked for (SG3A-F03: at most one per [`KNOWN_GPUS_MAX_AGE`]).
    asked: Option<u64>,
    /// The QPC time of the first enumeration that failed or was postponed since the last one that succeeded: the
    /// start of the window of the acceptance for now, for every agent and declaration (review R2-b finding 1).
    failing_since: Option<u64>,
}

/// What the known-GPU enumerations answer a message: the last listing that succeeded and its QPC time, and whether
/// its GPUs may be accepted for now (a failing episode began at most [`PROVISIONAL_MAX`] ago).
#[derive(Debug, Default)]
struct Known {
    listed: Option<(u64, Vec<EntityKey>)>,
    provisional: bool,
}

/// A declaration not judged yet against an enumeration made for it (none succeeded since it came, BC-784): the
/// GPUs of the last enumeration that succeeded are kept meanwhile, during the hub's window of the acceptance for now
/// only ([`withdraw_provisional`]), the others wait, uncounted, and it is judged at the agent's next message once an
/// enumeration made at `since` or later succeeded.
#[derive(Debug)]
struct Pending {
    decls: Vec<GpuDecl>,
    since: u64,
}

struct Inner {
    next_id: AgentId,
    agents: Vec<Agent>,
    configure: Configure,
    /// The cross-check verdicts of the last judged tick (SG3a-03, SG3AR-F01): every agent source of a GPU (`adlx`,
    /// `adl`, `nvml`) writes its values invalid when the GPU is excluded or has no recent verdict
    /// ([`AgentHub::set_gpu_verdicts`]).
    verdicts: Option<GpuVerdicts>,
}

/// The D3DKMT cross-check verdicts of one tick: its QPC and, for every GPU of the active agent's declaration,
/// the verdict on that GPU's agent values.
#[derive(Clone, Debug, PartialEq)]
struct GpuVerdicts {
    qpc: u64,
    verdicts: Vec<(EntityKey, Verdict)>,
}

/// The cross-check verdict on a GPU's agent values (SG3a-03; item 309, ING-07).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The edge temperature agrees with D3DKMT's, or the GPU has nothing to compare: the values are used.
    Agrees,
    /// The edge temperature disagreed at the latest ticks, fewer than `agent_gpu::DISAGREE_TICKS` in a row: the
    /// values are written STALE (no value) until it agrees again or is excluded.
    Suspect,
    /// Excluded after `agent_gpu::DISAGREE_TICKS` disagreeing ticks in a row: the values are SOURCE_ERROR.
    Excluded,
}

impl std::fmt::Debug for AgentHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentHub")
            .field("connected", &self.connected())
            .finish_non_exhaustive()
    }
}

fn lock(m: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The default settings sent to agents: GPU source on, 1 s interval (the ADLX default, sensors.md §5.4).
pub const DEFAULT_CONFIGURE: Configure = Configure {
    gpu: true,
    gpu_interval_ms: 1000,
};

impl AgentHub {
    /// The production hub: the active console session from `WTSGetActiveConsoleSessionId`, the known GPUs from
    /// the collector's D3DKMT enumeration through the settle gate (`perfy_collect::providers::gpu::inventory_gated`),
    /// QPC from the OS.
    pub fn new(configure: Configure) -> AgentHub {
        AgentHub::with(
            configure,
            Box::new(perfy_win::session::active_console_session),
            Box::new(|| {
                perfy_collect::providers::gpu::inventory_gated().map(|result| {
                    result.map(|inv| inv.gpus.into_iter().map(|g| g.entity).collect())
                })
            }),
            Box::new(|| {
                (
                    perfy_win::clock::qpc_now(),
                    perfy_win::clock::qpc_frequency(),
                )
            }),
        )
    }

    /// A hub with injected sources of the console session, the known GPUs and the QPC clock (tests).
    pub fn with(
        configure: Configure,
        console_session: Box<dyn Fn() -> Option<u32> + Send + Sync>,
        known_gpus: KnownGpus,
        qpc: QpcClock,
    ) -> AgentHub {
        AgentHub {
            inner: Mutex::new(Inner {
                next_id: 1,
                agents: Vec::new(),
                configure,
                verdicts: None,
            }),
            facts_listener: Mutex::new(None),
            console_session,
            known_gpus,
            known_cache: Mutex::new(KnownCache::default()),
            qpc,
            recording_stopped: std::sync::atomic::AtomicBool::new(false),
            wakers: crate::ipc::wakers::Wakers::default(),
        }
    }

    /// Registers the wake-up event of an agent session until the returned watch is dropped: raised after each change
    /// of the settings ([`AgentHub::set_configure`]) or of the recording switch (item 255).
    pub fn watch(
        &self,
        wake: std::sync::Arc<perfy_win::pipe::WakeEvent>,
    ) -> crate::ipc::wakers::Watch<'_> {
        self.wakers.watch(wake)
    }

    /// Whether recording is stopped from Settings (#88): agents are sent away with `Shutdown{RecordingStopped}`.
    pub fn recording_stopped(&self) -> bool {
        self.recording_stopped
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Sets whether recording is stopped ([`AgentHub::recording_stopped`]); a connected agent's session sends it
    /// away at once (its wake-up, item 255).
    pub fn set_recording_stopped(&self, stopped: bool) {
        self.recording_stopped
            .store(stopped, std::sync::atomic::Ordering::Release);
        self.wakers.wake_all();
    }

    /// Registers a connected agent; refused while another agent of its session is registered.
    pub fn register(&self, identity: Identity) -> Result<AgentId, Refused> {
        let mut inner = lock(&self.inner);
        if inner
            .agents
            .iter()
            .any(|a| a.identity.session == identity.session)
        {
            return Err(Refused::SessionTaken);
        }
        let id = inner.next_id;
        inner.next_id = inner.next_id.wrapping_add(1);
        inner.agents.push(Agent {
            id,
            identity,
            gpus: Vec::new(),
            generation: 0,
            pending: None,
            gpu_status: None,
            readings: HashMap::new(),
            rate: HashMap::new(),
            last_qpc: 0,
            idle: None,
            game_mode: None,
            foreground: None,
            game_listed: None,
            bitlocker: None,
            wsl: None,
            displays: None,
            game_bar: None,
            refresh: None,
            display: None,
            cooler: None,
            cooler_status: None,
            counters: Counters::default(),
        });
        Ok(id)
    }

    /// Forgets a disconnected agent and everything it sent.
    pub fn unregister(&self, id: AgentId) {
        lock(&self.inner).agents.retain(|a| a.id != id);
    }

    /// Sets the function called after an agent's Game Mode or BitLocker facts changed.
    pub fn set_facts_listener(&self, listener: FactsListener) {
        *self
            .facts_listener
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(listener);
    }

    /// The settings to send to agents.
    pub fn configure(&self) -> Configure {
        lock(&self.inner).configure
    }

    /// Changes the settings (configuration reload); the sessions are woken and send them (item 255).
    pub fn set_configure(&self, configure: Configure) {
        lock(&self.inner).configure = configure;
        self.wakers.wake_all();
    }

    /// The GPUs of the last D3DKMT enumeration that succeeded and its QPC time, and whether they may be accepted for
    /// now. An enumeration is asked for at most once per [`KNOWN_GPUS_MAX_AGE`] (and only when the settle gate allows
    /// it); one that fails or is postponed leaves the last list as it is (BC-784) and, the first of an episode,
    /// starts the hub's window of the acceptance for now, which no declaration or connection restarts; one that
    /// succeeds ends the episode.
    fn known_now(&self, now_qpc: u64, frequency: u64) -> Known {
        let mut cache = self
            .known_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let max_age = KNOWN_GPUS_MAX_AGE.as_secs().saturating_mul(frequency);
        let due = cache
            .asked
            .is_none_or(|at| now_qpc.saturating_sub(at) >= max_age);
        if due {
            cache.asked = Some(now_qpc);
            match (self.known_gpus)() {
                Some(Ok(gpus)) => {
                    cache.listed = Some((now_qpc, gpus));
                    cache.failing_since = None;
                }
                Some(Err(_)) | None => {
                    cache.failing_since.get_or_insert(now_qpc);
                }
            }
        }
        let window = PROVISIONAL_MAX.as_secs().saturating_mul(frequency);
        Known {
            listed: cache.listed.clone(),
            provisional: cache
                .failing_since
                .is_some_and(|since| now_qpc.saturating_sub(since) <= window),
        }
    }

    /// Whether agent `id` has a declaration waiting for its judgement.
    fn pending(&self, id: AgentId) -> bool {
        lock(&self.inner)
            .agents
            .iter()
            .any(|a| a.id == id && a.pending.is_some())
    }

    /// Applies one checked message of agent `id`. `Err` ends the connection (a protocol violation). Only a change
    /// of the console session agent's facts calls the facts listener (SG3A-F03: the facts of other sessions are
    /// never merged into the inventory, so they must not trigger snapshots). A declaration waiting for its
    /// judgement is judged first, when an enumeration made since it came succeeded.
    pub fn apply(&self, id: AgentId, message: AgentMessage) -> Result<(), String> {
        let (now_qpc, frequency) = (self.qpc)();
        let declares = matches!(&message, AgentMessage::Gpus(decls) if !decls.is_empty());
        let known = if declares || self.pending(id) {
            self.known_now(now_qpc, frequency)
        } else {
            Known::default()
        };
        let max_age = KNOWN_GPUS_MAX_AGE.as_secs().saturating_mul(frequency);
        let console = (self.console_session)();
        let changed = {
            let mut inner = lock(&self.inner);
            let agent = inner
                .agents
                .iter_mut()
                .find(|a| a.id == id)
                .ok_or("the agent is not registered")?;
            let judge = Judge {
                known: known.listed.as_ref(),
                provisional: known.provisional,
                now_qpc,
                max_age,
            };
            if !matches!(message, AgentMessage::Gpus(_)) {
                rejudge(agent, judge.known);
                withdraw_provisional(agent, judge.provisional);
            }
            let changed = Self::apply_to(agent, message, now_qpc, frequency, &judge)?;
            changed && Some(agent.identity.session) == console
        };
        if changed
            && let Some(listener) = self
                .facts_listener
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
        {
            listener();
        }
        Ok(())
    }

    /// Applies `message` to `agent`; `Ok(true)` when one of its inventory facts changed (Game Mode, BitLocker,
    /// `.wslconfig`, displays, Xbox Game Bar).
    fn apply_to(
        agent: &mut Agent,
        message: AgentMessage,
        now_qpc: u64,
        frequency: u64,
        judge: &Judge<'_>,
    ) -> Result<bool, String> {
        match message {
            AgentMessage::Hello { .. } => return Err("Hello came twice".to_owned()),
            AgentMessage::Heartbeat => {}
            AgentMessage::Gpus(decls) => declare(agent, decls, judge),
            AgentMessage::Samples(samples) => {
                let ahead = MAX_QPC_AHEAD.as_secs().saturating_mul(frequency);
                samples_in(agent, samples, now_qpc.saturating_add(ahead), frequency)?;
            }
            AgentMessage::Foreground(fg) => {
                let same = |l: &GameListed| {
                    fg.as_ref()
                        .is_some_and(|f| (f.pid, f.create_time) == (l.pid, l.create_time))
                };
                if !agent.game_listed.as_ref().is_some_and(same) {
                    agent.game_listed = None;
                }
                agent.foreground = fg;
            }
            AgentMessage::GameListed(listed) => {
                let current = agent
                    .foreground
                    .as_ref()
                    .is_some_and(|f| (f.pid, f.create_time) == (listed.pid, listed.create_time));
                if current {
                    agent.game_listed = Some(listed);
                } else {
                    agent.counters.stale_listings = agent.counters.stale_listings.saturating_add(1);
                }
            }
            AgentMessage::InputIdle { idle_ms } => agent.idle = Some((Instant::now(), idle_ms)),
            AgentMessage::GameMode(mode) => {
                let changed = agent.game_mode != Some(mode);
                agent.game_mode = Some(mode);
                return Ok(changed);
            }
            AgentMessage::BitLocker(volumes) => {
                let changed = agent.bitlocker.as_ref() != Some(&volumes);
                agent.bitlocker = Some(volumes);
                return Ok(changed);
            }
            AgentMessage::WslConfig(config) => {
                let changed = agent.wsl != Some(config);
                agent.wsl = Some(config);
                return Ok(changed);
            }
            AgentMessage::Displays(displays) => {
                let changed = agent.displays.as_ref() != Some(&displays);
                agent.displays = Some(displays);
                return Ok(changed);
            }
            AgentMessage::GameBar(state) => {
                let changed = agent.game_bar != Some(state);
                agent.game_bar = Some(state);
                return Ok(changed);
            }
            AgentMessage::ForegroundRefresh(hz) => {
                // Untrusted (ipc.md §7.3): only a plausible rate is kept; any other one is counted and, as a report
                // of no rate, ends the previous one, so a stale rate is never stored for a display that changed.
                let kept = hz.filter(|v| perfy_model::metrics::REFRESH_RANGE.contains(*v));
                if hz.is_some() && kept.is_none() {
                    agent.counters.rejected = agent.counters.rejected.saturating_add(1);
                }
                agent.refresh = Some((Instant::now(), kept));
            }
            // Item 466: an index the decoder accepted (at most MAX_DISPLAY_INDEX); a report of none ends the previous
            // one. Whether the inventory lists that many displays is the reader's check (the list may change).
            AgentMessage::ForegroundDisplay(index) => {
                agent.display = Some((Instant::now(), index));
            }
            AgentMessage::GpuStatus(status) => agent.gpu_status = Some(status),
            AgentMessage::Cooler(sample) => {
                let ahead = MAX_QPC_AHEAD.as_secs().saturating_mul(frequency);
                cooler_in(agent, sample, now_qpc.saturating_add(ahead), frequency)?;
            }
            AgentMessage::CoolerStatus(status) => agent.cooler_status = Some(status),
        }
        Ok(false)
    }

    fn with_active<T>(&self, f: impl FnOnce(&Agent) -> T) -> Option<T> {
        let console = (self.console_session)()?;
        let inner = lock(&self.inner);
        inner
            .agents
            .iter()
            .find(|a| a.identity.session == console)
            .map(f)
    }

    /// True when the active console session has no agent connection (`Status.no_agent_in_session`).
    pub fn no_agent_in_session(&self) -> bool {
        self.with_active(|_| ()).is_none()
    }

    /// The identity of the active session's agent.
    pub fn active_identity(&self) -> Option<Identity> {
        self.with_active(|a| a.identity.clone())
    }

    /// Connected agents (all sessions).
    pub fn connected(&self) -> usize {
        lock(&self.inner).agents.len()
    }

    /// The GPU declaration of the active agent and its generation (bumped at every declaration).
    pub fn gpus(&self) -> Option<(u64, Vec<KnownGpu>)> {
        self.with_active(|a| (a.generation, a.gpus.iter().flatten().cloned().collect()))
    }

    /// Records the cross-check verdicts of the tick at `qpc` for every GPU of the declaration (the `adlx` provider
    /// judges; SG3a-03, SG3A-F02, SG3AR-F01). They replace the previous tick's verdicts.
    pub fn set_gpu_verdicts(&self, qpc: u64, verdicts: Vec<(EntityKey, Verdict)>) {
        lock(&self.inner).verdicts = Some(GpuVerdicts { qpc, verdicts });
    }

    /// The latest cross-check verdict of GPU `entity`: the QPC of the judged tick and the verdict on its agent
    /// values; `None` when the GPU was not judged at the latest judged tick.
    pub fn gpu_verdict(&self, entity: &EntityKey) -> Option<(u64, Verdict)> {
        let inner = lock(&self.inner);
        let verdicts = inner.verdicts.as_ref()?;
        verdicts
            .verdicts
            .iter()
            .find(|(e, _)| e == entity)
            .map(|&(_, verdict)| (verdicts.qpc, verdict))
    }

    /// The active agent's GPU source status, if it sent one.
    pub fn gpu_status(&self) -> Option<SourceStatus> {
        self.with_active(|a| a.gpu_status.clone()).flatten()
    }

    /// The latest reading of `metric` on `entity` from the active agent.
    pub fn reading(&self, entity: &EntityKey, metric: AgentMetric) -> Option<Reading> {
        self.with_active(|a| a.readings.get(&(entity.clone(), metric)).copied())
            .flatten()
    }

    /// The active agent's Interactive flag, Game Mode, game listing and refresh rate.
    pub fn session_values(&self) -> Option<SessionValues> {
        self.with_active(|a| SessionValues {
            interactive: a
                .idle
                .and_then(|(at, idle_ms)| interactive(at.elapsed(), idle_ms)),
            game_mode: a.game_mode,
            game_listed: a.game_listed.map(|l| l.listed),
            refresh_hz: a
                .refresh
                .and_then(|(at, hz)| fresh_refresh(at.elapsed(), hz)),
            display_index: a
                .display
                .and_then(|(at, index)| fresh_display(at.elapsed(), index)),
        })
    }

    /// The active agent's latest cooler values and the QPC of their read (M9.9).
    pub fn cooler(&self) -> Option<(u64, Vec<CoolerValue>)> {
        self.with_active(|a| a.cooler.clone()).flatten()
    }

    /// The active agent's cooler source status, if it sent one.
    pub fn cooler_status(&self) -> Option<SourceStatus> {
        self.with_active(|a| a.cooler_status.clone()).flatten()
    }

    /// The active agent's foreground process and the agent's session (kept in memory only; the sink resolves
    /// it to a row of its own process snapshot, M8.14, M8.18).
    pub fn foreground(&self) -> Option<ForegroundReport> {
        self.with_active(|a| {
            a.foreground.as_ref().map(|f| ForegroundReport {
                session: a.identity.session,
                pid: f.pid,
                create_time: f.create_time,
                image: f.image.as_str().to_owned(),
            })
        })
        .flatten()
    }

    /// The active agent's facts for the inventory.
    pub fn facts(&self) -> Option<AgentFacts> {
        self.with_active(|a| AgentFacts {
            game_mode: a.game_mode,
            bitlocker: a.bitlocker.clone(),
            wsl: a.wsl,
            displays: a.displays.clone(),
            game_bar: a.game_bar,
        })
    }

    /// The counters of agent `id` (logged when it disconnects).
    pub fn counters_of(&self, id: AgentId) -> Option<Counters> {
        lock(&self.inner)
            .agents
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.counters)
    }
}

/// The Interactive flag from an idle time reported `age` ago: `None` when the report is stale.
pub fn interactive(age: Duration, idle_ms: u32) -> Option<bool> {
    if age > IDLE_REPORT_MAX_AGE {
        return None;
    }
    let idle = Duration::from_millis(u64::from(idle_ms)).saturating_add(age);
    Some(idle < INTERACTIVE_WITHIN)
}

/// Item 406: the refresh rate of a report kept `age` ago: `None` when the report is stale or held no plausible rate.
pub fn fresh_refresh(age: Duration, hz: Option<f64>) -> Option<f64> {
    hz.filter(|_| age <= REFRESH_REPORT_MAX_AGE)
}

/// Item 466: the display index of a report kept `age` ago, stale as the refresh rate it comes with: `None` when the
/// report is stale or held no index.
pub fn fresh_display(age: Duration, index: Option<u8>) -> Option<u8> {
    index.filter(|_| age <= REFRESH_REPORT_MAX_AGE)
}

/// What a declaration is judged against: the last D3DKMT enumeration that succeeded and its QPC time, whether its
/// GPUs may be accepted for now ([`Known`]), the QPC time of the message and [`KNOWN_GPUS_MAX_AGE`] in QPC ticks.
struct Judge<'a> {
    known: Option<&'a (u64, Vec<EntityKey>)>,
    provisional: bool,
    now_qpc: u64,
    max_age: u64,
}

/// Each declared GPU in declaration order if `known` lists it, `None` otherwise.
fn judged(decls: &[GpuDecl], known: &[EntityKey]) -> Vec<Option<KnownGpu>> {
    decls
        .iter()
        .map(|d| {
            let entity = d.instance.entity();
            known.contains(entity).then(|| KnownGpu {
                entity: entity.clone(),
                supported: d.supported.clone(),
                unsupported: d.unsupported.clone(),
            })
        })
        .collect()
}

/// Ends the judgement of a declaration whose `gpus` were judged against an enumeration made for it: a GPU it does
/// not list is unknown (SG3A, counted).
fn conclude(agent: &mut Agent) {
    let unknown = agent.gpus.iter().filter(|g| g.is_none()).count();
    let unknown = u64::try_from(unknown).unwrap_or(u64::MAX);
    agent.counters.unknown_gpus = agent.counters.unknown_gpus.saturating_add(unknown);
    agent.pending = None;
}

/// A new declaration. Judged against an enumeration at most [`KNOWN_GPUS_MAX_AGE`] old, it is final; otherwise
/// (none could be made now, BC-784) the GPUs of the last enumeration that succeeded are kept for now while the hub's
/// window allows it ([`PROVISIONAL_MAX`] from the first failure of the episode; after it nothing is kept), the other
/// declared GPUs neither kept nor counted, and the whole declaration waits for [`rejudge`]: a GPU of that older
/// list may be gone since, so its acceptance is confirmed or withdrawn by the first enumeration made after the
/// declaration came, never final without one.
fn declare(agent: &mut Agent, decls: Vec<GpuDecl>, judge: &Judge<'_>) {
    let fresh = judge
        .known
        .is_some_and(|(at, _)| judge.now_qpc.saturating_sub(*at) < judge.max_age);
    let listed = judge
        .known
        .filter(|_| fresh || judge.provisional)
        .map_or(&[][..], |(_, gpus)| gpus.as_slice());
    agent.gpus = judged(&decls, listed);
    agent.generation = agent.generation.wrapping_add(1);
    agent.readings.clear();
    agent.rate.clear();
    if fresh {
        conclude(agent);
    } else {
        agent.pending = Some(Pending {
            decls,
            since: judge.now_qpc,
        });
    }
}

/// Judges the waiting declaration of `agent` against `known` when that enumeration was made since the declaration
/// came; its GPUs change (a new generation) only when the judgement differs from the provisional one.
fn rejudge(agent: &mut Agent, known: Option<&(u64, Vec<EntityKey>)>) {
    let Some(pending) = &agent.pending else {
        return;
    };
    let Some((_, listed)) = known.filter(|(at, _)| *at >= pending.since) else {
        return;
    };
    let gpus = judged(&pending.decls, listed);
    if gpus != agent.gpus {
        agent.gpus = gpus;
        agent.generation = agent.generation.wrapping_add(1);
        // The readings of a GPU the judgement no longer keeps go with it.
        let kept = &agent.gpus;
        agent
            .readings
            .retain(|(entity, _), _| kept.iter().flatten().any(|g| &g.entity == entity));
    }
    conclude(agent);
}

/// Withdraws the GPUs a waiting declaration of `agent` accepted for now once the hub's window is over
/// (`provisional` false: the failing episode began more than [`PROVISIONAL_MAX`] ago; DEC-241, review R2 L2 and
/// R2-b finding 1): while every enumeration fails, a listing that may be hours old would otherwise keep them
/// accepted for the whole connection. The agent's GPU list keeps its positions but holds none of them (a new
/// generation; their readings go, as in [`rejudge`]); nothing is counted, since only a judgement against an
/// enumeration makes a GPU unknown, and the declaration keeps waiting: the first enumeration made since it came
/// judges it and accepts what it lists.
fn withdraw_provisional(agent: &mut Agent, provisional: bool) {
    if agent.pending.is_none() || provisional || agent.gpus.iter().all(Option::is_none) {
        return;
    }
    agent.gpus.iter_mut().for_each(|gpu| *gpu = None);
    agent.generation = agent.generation.wrapping_add(1);
    agent.readings.clear();
}

/// The cooler values of one message (untrusted, ipc.md §7.3): the read time must not go back or run ahead of the
/// collector's clock, at most two messages per second are kept (the agent sends one), NaN and infinities are
/// counted and dropped; finite values outside their range are kept for the assembler, which flags them
/// IMPLAUSIBLE (DEC-125).
fn cooler_in(
    agent: &mut Agent,
    sample: CoolerSample,
    latest_qpc: u64,
    frequency: u64,
) -> Result<(), String> {
    let previous = agent.cooler.as_ref().map(|(q, _)| *q);
    if previous.is_some_and(|q| sample.qpc < q) {
        return Err("a cooler sample older than the previous one".to_owned());
    }
    if sample.qpc > latest_qpc {
        return Err("a cooler sample time ahead of the collector's clock".to_owned());
    }
    if previous.is_some_and(|q| sample.qpc.saturating_sub(q) < frequency / 2) {
        agent.counters.rate_dropped = agent.counters.rate_dropped.saturating_add(1);
        return Ok(());
    }
    let values: Vec<CoolerValue> = sample
        .values
        .into_iter()
        .filter(|v| {
            // Finite only: a value outside the metric's range goes on to the assembler's plausibility check
            // (DEC-125, stored IMPLAUSIBLE); NaN and infinities stop here (T5-F07).
            let ok = v.value.is_finite();
            if !ok {
                agent.counters.rejected = agent.counters.rejected.saturating_add(1);
            }
            ok
        })
        .collect();
    agent.cooler = Some((sample.qpc, values));
    Ok(())
}

fn samples_in(
    agent: &mut Agent,
    samples: Samples,
    latest_qpc: u64,
    frequency: u64,
) -> Result<(), String> {
    if samples.qpc < agent.last_qpc {
        return Err("a sample older than the previous one".to_owned());
    }
    if samples.qpc > latest_qpc {
        return Err("a sample time ahead of the collector's clock".to_owned());
    }
    agent.last_qpc = samples.qpc;
    let mut seen: Vec<(u8, AgentMetric)> = Vec::with_capacity(samples.values.len());
    for v in samples.values {
        if seen.contains(&(v.gpu, v.metric)) {
            return Err("a GPU metric twice in one message".to_owned());
        }
        seen.push((v.gpu, v.metric));
        let gpu = agent
            .gpus
            .get(usize::from(v.gpu))
            .and_then(Option::as_ref)
            .filter(|g| g.supported.contains(&v.metric));
        let Some(gpu) = gpu else {
            agent.counters.rejected = agent.counters.rejected.saturating_add(1);
            continue;
        };
        // As for cooler values: finite, the range is the assembler's (DEC-125, T5-F07).
        if !v.value.is_finite() {
            agent.counters.rejected = agent.counters.rejected.saturating_add(1);
            continue;
        }
        // Windows of one second of the agent's (monotonic, checked above) sample times.
        let slot = agent
            .rate
            .entry((v.gpu, v.metric))
            .or_insert((samples.qpc, 0));
        if samples.qpc.saturating_sub(slot.0) >= frequency {
            *slot = (samples.qpc, 0);
        }
        if slot.1 >= MAX_SAMPLES_PER_SERIES_S {
            agent.counters.rate_dropped = agent.counters.rate_dropped.saturating_add(1);
            continue;
        }
        slot.1 = slot.1.saturating_add(1);
        agent.readings.insert(
            (gpu.entity.clone(), v.metric),
            Reading {
                qpc: samples.qpc,
                value: v.value,
            },
        );
    }
    Ok(())
}

/// The providers of everything the console session's agent reads, in their order: the session values (`agent`), the
/// AIO cooler (`kraken`), and the GPU values of ADLX (`adlx`, judged against D3DKMT), ADL (`adl`) and NVML (`nvml`).
/// The one list both hosts register (BC-2926): the service had its own list without `nvml`, so an installed Perfy
/// never wrote an NVIDIA GPU's values (the T4 session of 2026-11-09), while the console host the tests use did.
pub fn providers(
    hub: &std::sync::Arc<AgentHub>,
) -> Vec<Box<dyn perfy_collect::provider::Provider>> {
    use crate::{agent_cooler, agent_gpu, agent_source};
    use std::sync::Arc;
    vec![
        Box::new(agent_source::SessionProvider::new(Arc::clone(hub))),
        Box::new(agent_cooler::CoolerProvider::new(Arc::clone(hub))),
        Box::new(agent_gpu::GpuProvider::new(
            Arc::clone(hub),
            agent_gpu::SOURCE,
            Some(agent_gpu::d3dkmt_reference()),
        )),
        Box::new(agent_gpu::GpuProvider::new(
            Arc::clone(hub),
            agent_gpu::SOURCE_ADL,
            None,
        )),
        Box::new(agent_gpu::GpuProvider::new(
            Arc::clone(hub),
            agent_gpu::SOURCE_NVML,
            None,
        )),
    ]
}

#[cfg(test)]
#[path = "agent_hub_tests.rs"]
mod tests;
