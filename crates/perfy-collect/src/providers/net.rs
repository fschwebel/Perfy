//! Network providers (docs/design/sensors.md section 7).
//!
//! - [`factory`]: IP Helper `GetIfEntry2` per hardware interface (source `iphlp`): receive and send rates from
//!   octet-counter deltas over the tick's QPC interval, error and discard counts per tick, and link speeds.
//! - [`wlan_factory`]: WLAN `rssi` and `interface_state` opcodes only (source `wlan`), never location-gated data.
//!
//! Identity: `net/<InterfaceGuid>`, never the interface index or the PDH `Network Interface` instance name. The
//! GUID is an identifier: it appears only in entity keys, never in logs or messages. The interface LUID is a
//! per-boot lookup handle, re-resolved by GUID every [`WATCH_TICKS`] ticks.
//!
//! Only interfaces that are operational (IP Helper `IfOperStatusUp`, WLAN connected) are described: this
//! machine's Wi-Fi card exposes three extra hardware rows that are always down and would write zero traffic
//! forever. The set is rebuilt on `DeviceChange` (the runtime describes again) and reconciled with the interface
//! table every [`WATCH_TICKS`] ticks, which adds an interface that came up since (a Wi-Fi reconnect sends no
//! device notification; LA-01, BC-460) and drops one that left the table. A described interface that goes down
//! writes invalid samples without a flag, never zeros. A provider with nothing described reports its source
//! absent (NotPresent) on every tick, never Ok.
//!
//! Rates are stored in B/s like every byte rate; the UI shows network rates in bit/s (conventions.md section 7.1).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::provider::{Cadence, FrameWriter, Provider, ProviderError, RuntimeEvent, TickCtx};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, MetricName, SeriesDesc, SeriesKey, SeriesKind, SourceName};
use perfy_model::status::ReasonCode;
use perfy_model::time::{QpcInstant, qpc_micros_between};
use perfy_model::units::{Resolution, Unit};
use perfy_win::{net, wlan};

/// Source name of the IP Helper provider.
pub const SOURCE: &str = "iphlp";
/// Source name of the WLAN provider.
pub const SOURCE_WLAN: &str = "wlan";

/// Ticks between two reads of the interface table that reconcile the described set with it (BC-460): an
/// interface that comes up without a device notification (a Wi-Fi reconnect) is described within this many
/// seconds, and a re-enumerated one gets its new LUID.
pub const WATCH_TICKS: u32 = 5;

/// Width of the `MIB_IF_ROW2` octet, error and discard counters.
pub const COUNTER_BITS: u8 = 64;

/// `IfOperStatusUp` (ifdef.h): the interface can pass packets.
const IF_OPER_STATUS_UP: i32 = 1;
/// `IfOperStatusNotPresent` (ifdef.h): a hardware row whose device is absent (for example a disabled Wi-Fi
/// port), never carrying traffic.
const IF_OPER_STATUS_NOT_PRESENT: i32 = 6;

/// `wlan_interface_state_connected` (wlanapi.h).
const WLAN_CONNECTED: i32 = 1;

/// Series per interface: (metric, unit, resolution, kind).
const SERIES: [(&str, Unit, f64, SeriesKind); 8] = [
    // Byte rates: 1 KiB/s (storage.md section 9).
    ("net.rx", Unit::BytePerSecond, 1024.0, SeriesKind::Gauge),
    ("net.tx", Unit::BytePerSecond, 1024.0, SeriesKind::Gauge),
    // Counts per tick, from 64-bit cumulative counters.
    ("net.rx.errors", Unit::Count, 1.0, SeriesKind::Delta),
    ("net.tx.errors", Unit::Count, 1.0, SeriesKind::Delta),
    ("net.rx.discards", Unit::Count, 1.0, SeriesKind::Delta),
    ("net.tx.discards", Unit::Count, 1.0, SeriesKind::Delta),
    // Link speeds (bit/s from the driver, stored as B/s): 125 B/s = 1 kbit/s keeps every rate exact.
    ("net.link.rx", Unit::BytePerSecond, 125.0, SeriesKind::Gauge),
    ("net.link.tx", Unit::BytePerSecond, 125.0, SeriesKind::Gauge),
];
const PER_IF: usize = SERIES.len();
const LINK_RX: usize = 6;
const LINK_TX: usize = 7;

/// What to write for one series.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Out {
    Value(f64, SampleFlags),
    Invalid(SampleFlags),
}

/// A GUID in its canonical text form, lower case without braces (`EntityKey::net` adds them); the input is
/// ordered as its text form (`perfy_win::bytes::guid_to_u128`).
pub fn guid_text(g: u128) -> String {
    let h = format!("{g:032x}");
    let part = |a: usize, b: usize| h.get(a..b).unwrap_or_default().to_owned();
    format!(
        "{}-{}-{}-{}-{}",
        part(0, 8),
        part(8, 12),
        part(12, 16),
        part(16, 20),
        part(20, 32)
    )
}

/// The increase of a cumulative counter of `bits` bits (BC-05). A decrease of a counter narrower than 64 bits
/// is a wrap when the wrapped increase is at most half the range; any other decrease is a reset (`None`), as
/// are values that do not fit the width.
pub fn counter_delta(prev: u64, cur: u64, bits: u8) -> Option<u64> {
    if bits >= 64 {
        return cur.checked_sub(prev);
    }
    let modulus = 1u64.checked_shl(u32::from(bits))?;
    if prev >= modulus || cur >= modulus {
        return None;
    }
    if cur >= prev {
        return cur.checked_sub(prev);
    }
    let wrapped = modulus.checked_sub(prev)?.checked_add(cur)?;
    (wrapped <= modulus / 2).then_some(wrapped)
}

/// A link speed in bit/s as B/s; 0 and `u64::MAX` mean unknown (disconnected, BC-08).
pub fn link_speed(bits_per_second: u64) -> Out {
    match bits_per_second {
        0 | u64::MAX => Out::Invalid(SampleFlags::NONE),
        b => Out::Value(b as f64 / 8.0, SampleFlags::NONE),
    }
}

/// The cumulative counters of one read, in series order: in/out octets, errors, discards.
pub type Counters = [u64; 6];

pub fn counters(i: &net::Interface) -> Counters {
    [
        i.in_octets,
        i.out_octets,
        i.in_errors,
        i.out_errors,
        i.in_discards,
        i.out_discards,
    ]
}

/// The previous read of an interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Previous {
    pub counters: Counters,
    pub qpc: QpcInstant,
}

/// Rates (octets) and per-tick counts (errors, discards) since `prev`. Without a previous read every value is
/// invalid with RESET (BC-02); a decrease is a counter reset (RESET, BC-05); a non-positive interval is a
/// source error.
pub fn derive(
    prev: Option<&Previous>,
    cur: &Counters,
    qpc: QpcInstant,
    frequency: u64,
) -> [Out; 6] {
    let Some(prev) = prev else {
        return [Out::Invalid(SampleFlags::RESET); 6];
    };
    let us = qpc_micros_between(prev.qpc, qpc, frequency);
    if us <= 0 {
        return [Out::Invalid(SampleFlags::SOURCE_ERROR); 6];
    }
    let seconds = us as f64 / 1e6;
    let mut out = [Out::Invalid(SampleFlags::RESET); 6];
    for (k, (o, (&p, &c))) in out
        .iter_mut()
        .zip(prev.counters.iter().zip(cur.iter()))
        .enumerate()
    {
        if let Some(d) = counter_delta(p, c, COUNTER_BITS) {
            let v = if k < 2 { d as f64 / seconds } else { d as f64 };
            *o = Out::Value(v, SampleFlags::NONE);
        }
    }
    out
}

/// The RSSI series of one WLAN interface: only connected interfaces have a signal. A value is kept as read; the
/// runtime flags one outside the metric's range IMPLAUSIBLE (DEC-125; it was a source error).
pub fn rssi(connected: bool, dbm: Option<i32>) -> Out {
    match (connected, dbm) {
        (false, _) => Out::Invalid(SampleFlags::NONE),
        (true, Some(d)) => Out::Value(f64::from(d), SampleFlags::NONE),
        (true, None) => Out::Invalid(SampleFlags::SOURCE_ERROR),
    }
}

fn write(out: &mut FrameWriter, index: usize, o: Out) {
    match o {
        Out::Value(v, f) => out.put_flagged(index, v, f),
        Out::Invalid(f) => out.invalid(index, f),
    }
}

fn desc(
    metric: &str,
    entity: &EntityKey,
    source: &str,
    unit: Unit,
    lsb: f64,
    kind: SeriesKind,
) -> Option<SeriesDesc> {
    Some(SeriesDesc {
        key: SeriesKey {
            metric: MetricName::new(metric).ok()?,
            entity: entity.clone(),
            source: SourceName::new(source).ok()?,
        },
        unit,
        kind,
        resolution: Resolution::new(lsb)?,
        counter_bits: (kind == SeriesKind::Delta).then_some(COUNTER_BITS),
    })
}

// --- IP Helper provider ------------------------------------------------------------------------------------

/// The IP Helper calls of [`NetIphlp`]: the OS ([`OsIfTable`]), or a scripted table in tests.
pub trait IfTable: Send {
    /// The interface table (`GetIfTable2`).
    fn interfaces(&mut self) -> Result<Vec<net::Interface>, perfy_win::Error>;
    /// One interface row by LUID (`GetIfEntry2`).
    fn interface(&mut self, luid: u64) -> Result<net::Interface, perfy_win::Error>;
}

/// This machine's IP Helper.
pub struct OsIfTable;

impl IfTable for OsIfTable {
    fn interfaces(&mut self) -> Result<Vec<net::Interface>, perfy_win::Error> {
        net::interfaces()
    }

    fn interface(&mut self, luid: u64) -> Result<net::Interface, perfy_win::Error> {
        net::interface(luid)
    }
}

struct Iface {
    entity: EntityKey,
    guid: u128,
    luid: Option<u64>,
    prev: Option<Previous>,
}

/// Whether an interface-table row is a present hardware interface (connected or not): software, tunnel and
/// loopback interfaces and absent devices are left out.
pub fn keep(i: &net::Interface) -> bool {
    i.hardware && i.oper_status != IF_OPER_STATUS_NOT_PRESENT
}

/// Whether a present hardware interface is described now: only operational ones (`IfOperStatusUp`).
pub fn describable(i: &net::Interface) -> bool {
    keep(i) && i.oper_status == IF_OPER_STATUS_UP
}

/// IANA `ifType` of an Ethernet interface (`IF_TYPE_ETHERNET_CSMACD`, ipifcons.h).
const IF_TYPE_ETHERNET: u32 = 6;
/// IANA `ifType` of an IEEE 802.11 wireless interface (`IF_TYPE_IEEE80211`).
const IF_TYPE_IEEE80211: u32 = 71;
/// `NdisPhysicalMediumWirelessLan` (ntddndis.h): a wireless LAN through a miniport of the 802.11 interface.
const MEDIUM_WIRELESS_LAN: i32 = 1;
/// `NdisPhysicalMediumNative802_11`: a wireless LAN through a miniport of the Native 802.11 interface.
const MEDIUM_NATIVE_802_11: i32 = 9;
/// `NdisPhysicalMedium802_3`: an Ethernet (802.3) network.
const MEDIUM_802_3: i32 = 14;

/// The kind of a network interface, as the inventory writes it (`net.N.kind`, item 419, sensors.md section 12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An Ethernet interface over an Ethernet (802.3) medium: a network cable.
    Wired,
    /// An IEEE 802.11 interface, or one over a wireless LAN medium.
    WiFi,
    /// Any other: Bluetooth, mobile broadband, an Ethernet interface over another or an unspecified medium.
    Other,
}

impl Kind {
    /// The inventory value: `wired`, `wifi` or `other`.
    pub fn text(self) -> &'static str {
        match self {
            Kind::Wired => "wired",
            Kind::WiFi => "wifi",
            Kind::Other => "other",
        }
    }
}

/// The kind of an interface row from its `Type` (the IANA `ifType`) and its `PhysicalMediumType` (Microsoft Learn,
/// "MIB_IF_ROW2 structure (netioapi.h)", read 2026-11-23: 6 "An Ethernet network interface", 71 "An IEEE 802.11
/// wireless network interface"; media 1 and 9, wireless LAN through the 802.11 and the Native 802.11 interfaces, 14
/// "an Ethernet (802.3) network"). A wireless medium decides first: a wireless LAN driver may present its interface as
/// Ethernet. Values no row has are other, never wired.
pub fn kind(if_type: u32, physical_medium: i32) -> Kind {
    match (if_type, physical_medium) {
        (IF_TYPE_IEEE80211, _) | (_, MEDIUM_WIRELESS_LAN | MEDIUM_NATIVE_802_11) => Kind::WiFi,
        (IF_TYPE_ETHERNET, MEDIUM_802_3) => Kind::Wired,
        _ => Kind::Other,
    }
}

/// The series of one described interface from its current row. A row that is no longer operational gives
/// invalid samples without a flag (no traffic is not zero traffic, BC-08); its counters still become the
/// previous read, so the first sample after it comes back up is valid.
pub fn row_outputs(
    prev: Option<&Previous>,
    row: &net::Interface,
    qpc: QpcInstant,
    frequency: u64,
) -> ([Out; PER_IF], Previous) {
    let cur = counters(row);
    let next = Previous { counters: cur, qpc };
    if row.oper_status != IF_OPER_STATUS_UP {
        return ([Out::Invalid(SampleFlags::NONE); PER_IF], next);
    }
    let mut out = [Out::Invalid(SampleFlags::NONE); PER_IF];
    for (o, d) in out.iter_mut().zip(derive(prev, &cur, qpc, frequency)) {
        *o = d;
    }
    if let Some(o) = out.get_mut(LINK_RX) {
        *o = link_speed(row.receive_link_speed);
    }
    if let Some(o) = out.get_mut(LINK_TX) {
        *o = link_speed(row.transmit_link_speed);
    }
    (out, next)
}

/// The row of `table` that stands for the interface `guid`: its first operational row, else its first present
/// hardware row (`None` when it has neither). Describing and the watch both use this rule, so they never pick
/// different rows of a GUID that several present rows share (R23-F01, BC-460).
fn row_for(table: &[net::Interface], guid: u128) -> Option<&net::Interface> {
    let mut rows = table.iter().filter(|t| t.guid == guid);
    rows.clone()
        .find(|t| describable(t))
        .or_else(|| rows.find(|t| keep(t)))
}

/// The operational hardware interfaces of `table`, one per GUID, in table order.
fn operational(table: &[net::Interface]) -> Vec<Iface> {
    let mut out: Vec<Iface> = Vec::new();
    for i in table {
        if !describable(i) || out.iter().any(|o| o.guid == i.guid) {
            continue;
        }
        let Some(row) = row_for(table, i.guid) else {
            continue;
        };
        if let Ok(entity) = EntityKey::net(&guid_text(row.guid)) {
            out.push(Iface {
                entity,
                guid: row.guid,
                luid: Some(row.luid),
                prev: None,
            });
        }
    }
    out
}

/// The described set after a watch read of `table` (BC-460): a described interface that is still present
/// keeps its place and its previous read (re-resolved by GUID; a new LUID restarts its deltas), one that left
/// the table is dropped, and an operational one that is not described yet is appended. Returns whether the
/// set of described interfaces changed (the provider then describes again).
fn reconcile(ifaces: &mut Vec<Iface>, table: &[net::Interface]) -> bool {
    let before = ifaces.len();
    ifaces.retain_mut(|i| {
        let Some(row) = row_for(table, i.guid) else {
            return false;
        };
        if i.luid != Some(row.luid) {
            i.luid = Some(row.luid);
            i.prev = None;
        }
        true
    });
    let mut changed = ifaces.len() != before;
    for new in operational(table) {
        if !ifaces.iter().any(|i| i.guid == new.guid) {
            ifaces.push(new);
            changed = true;
        }
    }
    changed
}

/// Per-interface traffic, errors and link speed from IP Helper.
///
/// The described set is the operational interfaces when the provider is built or receives `DeviceChange`,
/// reconciled with the table every [`WATCH_TICKS`] ticks (BC-460): a Wi-Fi reconnect brings the interface back
/// up without any device notification, so a set rebuilt during a disconnect would otherwise stay without it
/// for good (LA-01). With nothing described, a tick reports the source absent (NotPresent) instead of an Ok
/// that delivers nothing.
pub struct NetIphlp {
    os: Box<dyn IfTable>,
    ifaces: Vec<Iface>,
    since_watch: u32,
    changed: bool,
}

impl NetIphlp {
    pub fn new() -> Result<NetIphlp, ProviderError> {
        NetIphlp::with_table(Box::new(OsIfTable))
    }

    /// The provider on `os`; Unavailable without any present hardware interface.
    pub fn with_table(mut os: Box<dyn IfTable>) -> Result<NetIphlp, ProviderError> {
        let table = os.interfaces().map_err(|e| ProviderError::Unavailable {
            reason: ReasonCode::NotSupported,
            detail: format!("interface table: {e}"),
        })?;
        if !table.iter().any(keep) {
            return Err(ProviderError::Unavailable {
                reason: ReasonCode::NotPresent,
                detail: "no hardware network interface".to_owned(),
            });
        }
        // Present but none operational (cable unplugged at start): no series until the watch sees one up.
        Ok(NetIphlp {
            ifaces: operational(&table),
            os,
            since_watch: 0,
            changed: false,
        })
    }

    /// Reads the table every [`WATCH_TICKS`] ticks and reconciles the described set with it.
    fn watch(&mut self) {
        self.since_watch = self.since_watch.saturating_add(1);
        if self.since_watch < WATCH_TICKS {
            return;
        }
        self.since_watch = 0;
        let Ok(table) = self.os.interfaces() else {
            return;
        };
        if reconcile(&mut self.ifaces, &table) {
            self.changed = true;
        }
    }

    /// Writes one tick of the described interfaces; with none, the source is absent (NotPresent).
    fn write_tick(&mut self, ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        if self.ifaces.is_empty() {
            return Err(ProviderError::Absent {
                reason: ReasonCode::NotPresent,
                detail: "no connected hardware network interface".to_owned(),
            });
        }
        for (n, iface) in self.ifaces.iter_mut().enumerate() {
            let base = n.saturating_mul(PER_IF);
            let row = iface.luid.map(|l| self.os.interface(l));
            let Some(Ok(row)) = row else {
                iface.prev = None;
                for k in 0..PER_IF {
                    out.invalid(base.saturating_add(k), SampleFlags::SOURCE_ERROR);
                }
                continue;
            };
            let (outs, next) = row_outputs(iface.prev.as_ref(), &row, ctx.qpc, ctx.qpc_frequency);
            for (k, o) in outs.into_iter().enumerate() {
                write(out, base.saturating_add(k), o);
            }
            iface.prev = Some(next);
        }
        Ok(())
    }
}

impl Provider for NetIphlp {
    fn source(&self) -> &str {
        SOURCE
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        self.ifaces
            .iter()
            .flat_map(|i| {
                SERIES
                    .iter()
                    .filter_map(|&(m, u, lsb, kind)| desc(m, &i.entity, SOURCE, u, lsb, kind))
            })
            .collect()
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn sample(&mut self, ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        // The watch runs after this tick is written with the described indexes; a change it makes is
        // described again by the runtime before the next tick.
        let result = self.write_tick(ctx, out);
        self.watch();
        result
    }

    fn on_event(&mut self, event: &RuntimeEvent) {
        match event {
            RuntimeEvent::Resume => {
                for i in &mut self.ifaces {
                    i.prev = None;
                }
            }
            // Rebuilt from the operational interfaces (possibly none); describe() follows.
            RuntimeEvent::DeviceChange => {
                if let Ok(table) = self.os.interfaces() {
                    self.ifaces = operational(&table);
                    self.since_watch = 0;
                    self.changed = false;
                }
            }
            _ => {}
        }
    }

    fn description_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
}

/// Builds the IP Helper network provider.
pub fn factory() -> Result<Box<dyn Provider>, ProviderError> {
    Ok(Box::new(NetIphlp::new()?))
}

// --- WLAN provider -----------------------------------------------------------------------------------------

/// The WLAN calls of [`Wifi`]: the OS client ([`wlan::Client`]), or a scripted client in tests.
pub trait WlanClient: Send {
    /// The WLAN interfaces with their state (`WlanEnumInterfaces`).
    fn interfaces(&mut self) -> Result<Vec<wlan::WlanInterface>, perfy_win::Error>;
    /// `wlan_intf_opcode_interface_state`.
    fn interface_state(&mut self, guid: &wlan::Guid) -> Result<i32, perfy_win::Error>;
    /// `wlan_intf_opcode_rssi`, in dBm.
    fn rssi(&mut self, guid: &wlan::Guid) -> Result<i32, perfy_win::Error>;
}

impl WlanClient for wlan::Client {
    fn interfaces(&mut self) -> Result<Vec<wlan::WlanInterface>, perfy_win::Error> {
        wlan::Client::interfaces(self)
    }

    fn interface_state(&mut self, guid: &wlan::Guid) -> Result<i32, perfy_win::Error> {
        wlan::Client::interface_state(self, guid)
    }

    fn rssi(&mut self, guid: &wlan::Guid) -> Result<i32, perfy_win::Error> {
        wlan::Client::rssi(self, guid)
    }
}

/// `ERROR_SERVICE_NOT_ACTIVE`: `WlanOpenHandle` while the WLAN AutoConfig service is not running.
const WLAN_SERVICE_NOT_ACTIVE: u32 = 1062;

/// Opens the OS WLAN client (a seam for tests).
pub type WlanOpener = Box<dyn FnMut() -> Result<Box<dyn WlanClient>, perfy_win::Error> + Send>;

/// A WLAN client opened on first use (item 221): at boot the collector can start before the WLAN AutoConfig
/// service, and `WlanOpenHandle` then fails with `ERROR_SERVICE_NOT_ACTIVE` (seen on a laptop, 2026-11-11: the
/// source stayed Unavailable for the whole run). Each call while closed tries to open it again; the watch calls
/// every [`WATCH_TICKS`] ticks, so the provider recovers once the service runs.
struct DeferredWlan {
    open: WlanOpener,
    client: Option<Box<dyn WlanClient>>,
}

impl DeferredWlan {
    fn client(&mut self) -> Result<&mut Box<dyn WlanClient>, perfy_win::Error> {
        if self.client.is_none() {
            self.client = Some((self.open)()?);
        }
        self.client.as_mut().ok_or(perfy_win::Error::Os {
            api: "WlanOpenHandle",
            kind: perfy_win::CodeKind::Win32,
            code: WLAN_SERVICE_NOT_ACTIVE,
        })
    }
}

impl WlanClient for DeferredWlan {
    fn interfaces(&mut self) -> Result<Vec<wlan::WlanInterface>, perfy_win::Error> {
        self.client()?.interfaces()
    }

    fn interface_state(&mut self, guid: &wlan::Guid) -> Result<i32, perfy_win::Error> {
        self.client()?.interface_state(guid)
    }

    fn rssi(&mut self, guid: &wlan::Guid) -> Result<i32, perfy_win::Error> {
        self.client()?.rssi(guid)
    }
}

/// The connected WLAN interfaces of `all`, in list order.
fn connected(all: &[wlan::WlanInterface]) -> Vec<(EntityKey, wlan::Guid)> {
    all.iter()
        .filter(|i| i.state == WLAN_CONNECTED)
        .filter_map(|i| Some((EntityKey::net(&guid_text(i.guid_u128())).ok()?, i.guid)))
        .collect()
}

/// The described WLAN set after a watch read of `all` (BC-460): interfaces that left the list are dropped,
/// connected ones not described yet are appended. Returns whether the set changed.
fn reconcile_wlan(ifaces: &mut Vec<(EntityKey, wlan::Guid)>, all: &[wlan::WlanInterface]) -> bool {
    let present: Vec<EntityKey> = all
        .iter()
        .filter_map(|i| EntityKey::net(&guid_text(i.guid_u128())).ok())
        .collect();
    let before = ifaces.len();
    ifaces.retain(|(e, _)| present.contains(e));
    let mut changed = ifaces.len() != before;
    for new in connected(all) {
        if !ifaces.iter().any(|(e, _)| *e == new.0) {
            ifaces.push(new);
            changed = true;
        }
    }
    changed
}

/// Wi-Fi signal strength per WLAN interface.
///
/// Like [`NetIphlp`], the described set is the connected interfaces at build time and on `DeviceChange`,
/// reconciled with the interface list every [`WATCH_TICKS`] ticks (BC-460); with nothing described, a tick
/// reports the source absent (NotPresent).
pub struct Wifi {
    client: Box<dyn WlanClient>,
    ifaces: Vec<(EntityKey, wlan::Guid)>,
    since_watch: u32,
    changed: bool,
    /// The WLAN AutoConfig service was not running at the last open (item 221): the ticks say so.
    waiting_service: bool,
}

impl Wifi {
    pub fn new() -> Result<Wifi, ProviderError> {
        Wifi::with_opener(Box::new(|| {
            wlan::Client::open().map(|c| Box::new(c) as Box<dyn WlanClient>)
        }))
    }

    /// The provider on the client `open` gives. While the WLAN AutoConfig service is not running
    /// (`ERROR_SERVICE_NOT_ACTIVE`: at boot, or a PC without Wi-Fi where it never starts), the source is absent and
    /// the open is tried again at each watch; any other open failure makes it Unavailable.
    pub fn with_opener(mut open: WlanOpener) -> Result<Wifi, ProviderError> {
        match open() {
            Ok(client) => Wifi::with_client(client),
            Err(e) if e.code() == Some((perfy_win::CodeKind::Win32, WLAN_SERVICE_NOT_ACTIVE)) => {
                Ok(Wifi {
                    client: Box::new(DeferredWlan { open, client: None }),
                    ifaces: Vec::new(),
                    since_watch: 0,
                    changed: false,
                    waiting_service: true,
                })
            }
            Err(e) => Err(ProviderError::Unavailable {
                reason: ReasonCode::NotPresent,
                detail: format!("WLAN client: {e}"),
            }),
        }
    }

    /// The provider on `client`; Unavailable without any WLAN interface.
    pub fn with_client(mut client: Box<dyn WlanClient>) -> Result<Wifi, ProviderError> {
        let all = client
            .interfaces()
            .map_err(|e| ProviderError::Unavailable {
                reason: ReasonCode::NotSupported,
                detail: format!("WLAN interfaces: {e}"),
            })?;
        if all.is_empty() {
            return Err(ProviderError::Unavailable {
                reason: ReasonCode::NotPresent,
                detail: "no WLAN interface".to_owned(),
            });
        }
        // Present but not connected: no series until the watch sees one connected.
        Ok(Wifi {
            ifaces: connected(&all),
            client,
            since_watch: 0,
            changed: false,
            waiting_service: false,
        })
    }

    /// Reads the interface list every [`WATCH_TICKS`] ticks and reconciles the described set with it.
    fn watch(&mut self) {
        self.since_watch = self.since_watch.saturating_add(1);
        if self.since_watch < WATCH_TICKS {
            return;
        }
        self.since_watch = 0;
        let Ok(all) = self.client.interfaces() else {
            return;
        };
        self.waiting_service = false;
        if reconcile_wlan(&mut self.ifaces, &all) {
            self.changed = true;
        }
    }

    /// Writes one tick of the described interfaces; with none, the source is absent (NotPresent).
    fn write_tick(&mut self, out: &mut FrameWriter) -> Result<(), ProviderError> {
        if self.ifaces.is_empty() {
            let detail = if self.waiting_service {
                "the WLAN AutoConfig service is not running; checked again every 5 s"
            } else {
                "no connected WLAN interface"
            };
            return Err(ProviderError::Absent {
                reason: ReasonCode::NotPresent,
                detail: detail.to_owned(),
            });
        }
        for (n, (_, guid)) in self.ifaces.iter().enumerate() {
            let o = match self.client.interface_state(guid) {
                Ok(state) => {
                    let connected = state == WLAN_CONNECTED;
                    let dbm = if connected {
                        self.client.rssi(guid).ok()
                    } else {
                        None
                    };
                    rssi(connected, dbm)
                }
                Err(_) => Out::Invalid(SampleFlags::SOURCE_ERROR),
            };
            write(out, n, o);
        }
        Ok(())
    }
}

impl Provider for Wifi {
    fn source(&self) -> &str {
        SOURCE_WLAN
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        self.ifaces
            .iter()
            .filter_map(|(e, _)| {
                desc(
                    "net.wifi.rssi",
                    e,
                    SOURCE_WLAN,
                    Unit::DecibelMilliwatt,
                    1.0,
                    SeriesKind::Gauge,
                )
            })
            .collect()
    }

    fn cadence(&self) -> Cadence {
        Cadence::FAST_1S
    }

    fn sample(&mut self, _ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        // As for IP Helper: the watch runs after this tick is written with the described indexes.
        let result = self.write_tick(out);
        self.watch();
        result
    }

    fn on_event(&mut self, event: &RuntimeEvent) {
        if *event == RuntimeEvent::DeviceChange
            && let Ok(all) = self.client.interfaces()
        {
            self.ifaces = connected(&all);
            self.since_watch = 0;
            self.changed = false;
        }
    }

    fn description_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
}

/// Builds the WLAN provider.
pub fn wlan_factory() -> Result<Box<dyn Provider>, ProviderError> {
    Ok(Box::new(Wifi::new()?))
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;
    use perfy_model::time::Timestamp;
    use perfy_testkit::check;
    use std::collections::HashSet;
    use std::time::{Duration, Instant};

    #[test]
    fn guids_format_like_their_text_form() {
        let g = 0x0f1e2d3c_4b5a_6978_8796_a5b4c3d2e1f0_u128;
        assert_eq!(guid_text(g), "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0");
        assert_eq!(
            EntityKey::net(&guid_text(g)).unwrap().as_str(),
            "net/{0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0}"
        );
        assert_eq!(guid_text(0), "00000000-0000-0000-0000-000000000000");
    }

    #[test]
    fn counter_deltas_handle_increase_wrap_and_reset() {
        assert_eq!(counter_delta(10, 25, 64), Some(15));
        assert_eq!(
            counter_delta(25, 10, 64),
            None,
            "a 64-bit decrease is a reset"
        );
        assert_eq!(
            counter_delta(u32::MAX as u64 - 4, 5, 32),
            Some(10),
            "32-bit wrap"
        );
        assert_eq!(
            counter_delta(1_000, 10, 32),
            None,
            "a large decrease is a reset"
        );
        assert_eq!(
            counter_delta(1 << 33, 10, 32),
            None,
            "value wider than the counter"
        );
        assert_eq!(counter_delta(7, 7, 8), Some(0));
    }

    /// Regression (BC-05): the delta helper agrees with a naive modular oracle whenever the true increase is
    /// at most half the counter range, and never reports more than half the range.
    #[test]
    fn counter_deltas_match_a_modular_oracle() {
        check("net-counter-delta", 50_000, |rng, _| {
            let bits = [8u8, 16, 32, 48, 64][rng.below(5) as usize];
            let modulus: u128 = 1u128 << bits;
            let prev = (u128::from(rng.next_u64()) % modulus) as u64;
            let step = u128::from(rng.next_u64()) % modulus;
            let cur = ((u128::from(prev) + step) % modulus) as u64;
            let got = counter_delta(prev, cur, bits);
            let wrapped = u128::from(cur) < u128::from(prev);
            let expected = if bits == 64 && wrapped {
                None
            } else if step <= modulus / 2 || !wrapped {
                Some(step as u64)
            } else {
                None
            };
            if got == expected {
                Ok(())
            } else {
                Err(format!(
                    "bits {bits} prev {prev} cur {cur}: {got:?} != {expected:?}"
                ))
            }
        });
    }

    #[test]
    fn link_speed_sentinels_are_not_measurements() {
        assert_eq!(link_speed(0), Out::Invalid(SampleFlags::NONE));
        assert_eq!(link_speed(u64::MAX), Out::Invalid(SampleFlags::NONE));
        assert_eq!(
            link_speed(2_500_000_000),
            Out::Value(312_500_000.0, SampleFlags::NONE)
        );
    }

    const FREQ: u64 = 10_000_000;

    /// Regression (BC-02): without a previous read every value is invalid with RESET, not zero.
    #[test]
    fn the_first_read_is_invalid_with_reset() {
        let out = derive(None, &[1, 2, 3, 4, 5, 6], QpcInstant(0), FREQ);
        assert!(out.iter().all(|&o| o == Out::Invalid(SampleFlags::RESET)));
    }

    #[test]
    fn rates_use_the_qpc_interval_and_counts_are_per_tick() {
        let prev = Previous {
            counters: [1_000, 2_000, 5, 0, 1, 0],
            qpc: QpcInstant(FREQ),
        };
        // 2 s later.
        let out = derive(
            Some(&prev),
            &[3_000, 2_500, 7, 0, 1, 3],
            QpcInstant(3 * FREQ),
            FREQ,
        );
        assert_eq!(
            out,
            [
                Out::Value(1_000.0, SampleFlags::NONE),
                Out::Value(250.0, SampleFlags::NONE),
                Out::Value(2.0, SampleFlags::NONE),
                Out::Value(0.0, SampleFlags::NONE),
                Out::Value(0.0, SampleFlags::NONE),
                Out::Value(3.0, SampleFlags::NONE),
            ]
        );
    }

    /// Regression (BC-05): a counter that went backwards (driver restart) gives RESET for that series only.
    #[test]
    fn a_counter_reset_invalidates_only_its_series() {
        let prev = Previous {
            counters: [1_000, 2_000, 5, 0, 0, 0],
            qpc: QpcInstant(0),
        };
        let out = derive(
            Some(&prev),
            &[10, 2_100, 5, 0, 0, 0],
            QpcInstant(FREQ),
            FREQ,
        );
        assert_eq!(out[0], Out::Invalid(SampleFlags::RESET));
        assert_eq!(out[1], Out::Value(100.0, SampleFlags::NONE));
    }

    #[test]
    fn a_non_positive_interval_is_a_source_error() {
        let prev = Previous {
            counters: [0; 6],
            qpc: QpcInstant(FREQ),
        };
        let out = derive(Some(&prev), &[1; 6], QpcInstant(FREQ), FREQ);
        assert!(
            out.iter()
                .all(|&o| o == Out::Invalid(SampleFlags::SOURCE_ERROR))
        );
    }

    #[test]
    fn only_present_hardware_interfaces_are_kept() {
        let row = |hardware, oper_status| net::Interface {
            luid: 1,
            index: 1,
            guid: 1,
            if_type: 71,
            hardware,
            oper_status,
            media_connect_state: 0,
            physical_medium: 0,
            transmit_link_speed: 0,
            receive_link_speed: 0,
            in_octets: 0,
            out_octets: 0,
            in_errors: 0,
            out_errors: 0,
            in_discards: 0,
            out_discards: 0,
        };
        assert!(keep(&row(true, 1)), "up");
        assert!(keep(&row(true, 2)), "down (cable unplugged)");
        assert!(!keep(&row(true, IF_OPER_STATUS_NOT_PRESENT)));
        assert!(!keep(&row(false, 1)), "software interface");
    }

    fn wifi_row(oper_status: i32, octets: u64) -> net::Interface {
        let speed = if oper_status == 1 { 1_441_200_000 } else { 0 };
        net::Interface {
            luid: 1,
            index: 1,
            guid: 1,
            if_type: 71,
            hardware: true,
            oper_status,
            media_connect_state: if oper_status == 1 { 1 } else { 2 },
            physical_medium: 9,
            transmit_link_speed: speed,
            receive_link_speed: speed,
            in_octets: octets,
            out_octets: octets,
            in_errors: 0,
            out_errors: 0,
            in_discards: 0,
            out_discards: 0,
        }
    }

    /// Regression: the Wi-Fi card's three always-down extra ports were described and wrote zero traffic. Only
    /// operational interfaces are described.
    #[test]
    fn only_operational_hardware_interfaces_are_described() {
        assert!(describable(&wifi_row(1, 0)));
        for down in [2, 5, 7, IF_OPER_STATUS_NOT_PRESENT] {
            assert!(!describable(&wifi_row(down, 0)), "oper status {down}");
        }
        let mut software = wifi_row(1, 0);
        software.hardware = false;
        assert!(!describable(&software));
    }

    /// Regression: a described interface that is down writes invalid samples without a flag, never zeros, and
    /// its first sample after coming back up is valid.
    #[test]
    fn a_down_interface_writes_no_zero_samples() {
        let prev = Previous {
            counters: [500; 6],
            qpc: QpcInstant(0),
        };
        let (outs, next) = row_outputs(Some(&prev), &wifi_row(2, 500), QpcInstant(FREQ), FREQ);
        assert!(outs.iter().all(|&o| o == Out::Invalid(SampleFlags::NONE)));
        let (outs, _) = row_outputs(Some(&next), &wifi_row(1, 1_500), QpcInstant(2 * FREQ), FREQ);
        assert_eq!(outs[0], Out::Value(1_000.0, SampleFlags::NONE));
        assert_eq!(outs[LINK_RX], Out::Value(180_150_000.0, SampleFlags::NONE));
    }

    #[test]
    fn rssi_needs_a_connection_and_a_plausible_value() {
        assert_eq!(rssi(false, Some(-50)), Out::Invalid(SampleFlags::NONE));
        assert_eq!(rssi(true, Some(-50)), Out::Value(-50.0, SampleFlags::NONE));
        // DEC-125 (BC-551): kept as read; the runtime flags one outside the range IMPLAUSIBLE.
        assert_eq!(rssi(true, Some(500)), Out::Value(500.0, SampleFlags::NONE));
        assert_eq!(rssi(true, None), Out::Invalid(SampleFlags::SOURCE_ERROR));
    }

    // --- scripted tables (LA-01, BC-460) --------------------------------------------------------------

    /// The GUID of the scripted Wi-Fi interface.
    const WIFI: u128 = 0x90d4_b67a_0000_4000_8000_0000_0000_0001;
    /// An always-down extra port of the same card.
    const EXTRA: u128 = 0x90d4_b67a_0000_4000_8000_0000_0000_0002;

    fn row(guid: u128, luid: u64, oper_status: i32, octets: u64) -> net::Interface {
        net::Interface {
            luid,
            guid,
            ..wifi_row(oper_status, octets)
        }
    }

    /// An interface table the test edits between ticks.
    #[derive(Clone, Default)]
    struct Scripted(std::sync::Arc<std::sync::Mutex<Vec<net::Interface>>>);

    impl Scripted {
        fn set(&self, rows: Vec<net::Interface>) {
            *self.0.lock().unwrap() = rows;
        }
    }

    impl IfTable for Scripted {
        fn interfaces(&mut self) -> Result<Vec<net::Interface>, perfy_win::Error> {
            Ok(self.0.lock().unwrap().clone())
        }

        fn interface(&mut self, luid: u64) -> Result<net::Interface, perfy_win::Error> {
            self.0
                .lock()
                .unwrap()
                .iter()
                .find(|r| r.luid == luid)
                .copied()
                .ok_or(perfy_win::Error::Os {
                    api: "GetIfEntry2",
                    kind: perfy_win::CodeKind::Win32,
                    code: 1168,
                })
        }
    }

    /// What the runtime does on one tick: describe again when the provider asks, then sample.
    struct Lane {
        series: usize,
        tick: u64,
    }

    impl Lane {
        fn new(p: &dyn Provider) -> Lane {
            Lane {
                series: p.describe().len(),
                tick: 0,
            }
        }

        fn device_change(&mut self, p: &mut dyn Provider) {
            p.on_event(&RuntimeEvent::DeviceChange);
            self.series = p.describe().len();
        }

        fn tick(&mut self, p: &mut dyn Provider) -> (Result<(), ProviderError>, FrameWriter) {
            if p.description_changed() {
                self.series = p.describe().len();
            }
            self.tick += 1;
            let ctx = TickCtx {
                tick: Timestamp::from_secs(self.tick as i64),
                qpc: QpcInstant(self.tick * FREQ),
                qpc_frequency: FREQ,
            };
            let mut out = FrameWriter::new();
            let r = p.sample(&ctx, &mut out);
            for &(i, _, _) in out.entries() {
                assert!(i < self.series, "index {i} written outside describe()");
            }
            (r, out)
        }

        /// Ticks until the provider writes a valid `net.rx` (index 0) or `limit` ticks passed.
        fn ticks_to_first_rate(&mut self, p: &mut dyn Provider, limit: u64) -> Option<u64> {
            for n in 1..=limit {
                let (r, out) = self.tick(p);
                if r.is_ok() && out.entries().iter().any(|&(i, v, _)| i == 0 && v.is_some()) {
                    return Some(n);
                }
            }
            None
        }
    }

    fn absent_not_present(r: &Result<(), ProviderError>) -> bool {
        matches!(
            r,
            Err(ProviderError::Absent {
                reason: ReasonCode::NotPresent,
                ..
            })
        )
    }

    /// Regression (LA-01, BC-460): a device change during a Wi-Fi disconnect emptied the described set and the
    /// reconnect, which sends no device notification, never brought the interface back: the source said Ok
    /// with no series for good. The watch describes it again within WATCH_TICKS ticks, and the empty set is
    /// reported absent, not Ok.
    #[test]
    fn a_wifi_reconnect_after_a_device_change_is_described_again() {
        let os = Scripted::default();
        os.set(vec![row(WIFI, 7, 1, 1_000), row(EXTRA, 8, 2, 0)]);
        let mut p = NetIphlp::with_table(Box::new(os.clone())).unwrap();
        let mut lane = Lane::new(&p);
        assert_eq!(lane.series, PER_IF, "the Wi-Fi interface only");
        // Disconnect (IfOperStatusDormant) and a device change while it lasts.
        os.set(vec![row(WIFI, 7, 5, 1_000), row(EXTRA, 8, 2, 0)]);
        lane.device_change(&mut p);
        assert_eq!(lane.series, 0);
        let (r, _) = lane.tick(&mut p);
        assert!(absent_not_present(&r), "nothing described is not Ok: {r:?}");
        // Reconnect: no device notification.
        os.set(vec![row(WIFI, 7, 1, 2_000), row(EXTRA, 8, 2, 0)]);
        let n = lane.ticks_to_first_rate(&mut p, u64::from(WATCH_TICKS) + 2);
        assert!(n.is_some(), "the reconnected interface never wrote a rate");
        assert_eq!(lane.series, PER_IF);
        assert_eq!(
            p.describe()[0].key.entity,
            EntityKey::net(&guid_text(WIFI)).unwrap()
        );
    }

    /// Regression (BC-460): an interface that was down when the provider started is described once it is up.
    #[test]
    fn an_interface_down_at_start_is_described_once_up() {
        let os = Scripted::default();
        os.set(vec![row(WIFI, 7, 2, 0)]);
        let mut p = NetIphlp::with_table(Box::new(os.clone())).unwrap();
        let mut lane = Lane::new(&p);
        assert_eq!(lane.series, 0);
        os.set(vec![row(WIFI, 7, 1, 0)]);
        assert!(
            lane.ticks_to_first_rate(&mut p, u64::from(WATCH_TICKS) + 2)
                .is_some()
        );
    }

    /// Regression (BC-460): a re-enumerated interface (same GUID, new LUID) keeps its series and restarts its
    /// deltas; one that left the table is no longer described. An always-down port is never described.
    #[test]
    fn the_watch_follows_a_new_luid_and_drops_a_removed_interface() {
        let os = Scripted::default();
        os.set(vec![row(WIFI, 7, 1, 0), row(EXTRA, 8, 2, 0)]);
        let mut p = NetIphlp::with_table(Box::new(os.clone())).unwrap();
        let mut lane = Lane::new(&p);
        os.set(vec![row(WIFI, 9, 1, 0), row(EXTRA, 8, 2, 0)]);
        let n = lane.ticks_to_first_rate(&mut p, u64::from(WATCH_TICKS) + 2);
        assert!(n.is_some(), "no rate after the LUID change");
        assert_eq!(lane.series, PER_IF, "same interface, same series");
        os.set(vec![row(EXTRA, 8, 2, 0)]);
        for _ in 0..=WATCH_TICKS {
            let _ = lane.tick(&mut p);
        }
        assert_eq!(
            lane.series, 0,
            "the removed interface is no longer described"
        );
    }

    /// Regression (R23-F01, BC-460): with two present rows of one GUID, the first down and the second up,
    /// describing took the up row but the watch re-resolved the GUID to the first present row (down), so the
    /// interface wrote invalid samples from the first watch on. Both now take the first up row.
    #[test]
    fn describe_and_watch_resolve_a_shared_guid_to_the_same_row() {
        let os = Scripted::default();
        let table = |octets| vec![row(WIFI, 7, 2, 0), row(WIFI, 9, 1, octets)];
        os.set(table(0));
        let mut p = NetIphlp::with_table(Box::new(os.clone())).unwrap();
        let mut lane = Lane::new(&p);
        assert_eq!(lane.series, PER_IF, "one entity for the GUID");
        for t in 1..=u64::from(WATCH_TICKS) * 3 {
            os.set(table(t * 1_000));
            let (r, out) = lane.tick(&mut p);
            assert!(r.is_ok());
            if t >= 2 {
                let rx = out.entries().iter().find(|e| e.0 == 0).map(|e| e.1);
                assert_eq!(rx, Some(Some(1_000.0)), "tick {t}: the up row's rate");
            }
        }
    }

    /// A WLAN client the test edits between ticks: (GUID, state) per interface, RSSI -50 dBm when connected.
    #[derive(Clone, Default)]
    struct ScriptedWlan(std::sync::Arc<std::sync::Mutex<Vec<(u32, i32)>>>);

    fn wlan_guid(n: u32) -> wlan::Guid {
        wlan::Guid {
            data1: n,
            data2: 0,
            data3: 0,
            data4: [0; 8],
        }
    }

    impl WlanClient for ScriptedWlan {
        fn interfaces(&mut self) -> Result<Vec<wlan::WlanInterface>, perfy_win::Error> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .iter()
                .map(|&(n, state)| wlan::WlanInterface {
                    guid: wlan_guid(n),
                    state,
                })
                .collect())
        }

        fn interface_state(&mut self, guid: &wlan::Guid) -> Result<i32, perfy_win::Error> {
            let found = self
                .0
                .lock()
                .unwrap()
                .iter()
                .find(|i| i.0 == guid.data1)
                .map(|i| i.1);
            found.ok_or(perfy_win::Error::Os {
                api: "WlanQueryInterface",
                kind: perfy_win::CodeKind::Win32,
                code: 2,
            })
        }

        fn rssi(&mut self, _guid: &wlan::Guid) -> Result<i32, perfy_win::Error> {
            Ok(-50)
        }
    }

    /// Regression (LA-01, BC-460): the WLAN provider lost its interface the same way (a device change while
    /// disconnected) and kept an Ok status with no series.
    #[test]
    fn a_wlan_reconnect_after_a_device_change_is_described_again() {
        let os = ScriptedWlan::default();
        *os.0.lock().unwrap() = vec![(1, WLAN_CONNECTED)];
        let mut p = Wifi::with_client(Box::new(os.clone())).unwrap();
        let mut lane = Lane::new(&p);
        assert_eq!(lane.series, 1);
        *os.0.lock().unwrap() = vec![(1, 4)];
        lane.device_change(&mut p);
        assert_eq!(lane.series, 0);
        let (r, _) = lane.tick(&mut p);
        assert!(absent_not_present(&r), "nothing described is not Ok: {r:?}");
        *os.0.lock().unwrap() = vec![(1, WLAN_CONNECTED)];
        let n = lane.ticks_to_first_rate(&mut p, u64::from(WATCH_TICKS) + 2);
        assert!(
            n.is_some(),
            "the reconnected interface never wrote its RSSI"
        );
        assert_eq!(lane.series, 1);
    }

    /// Item 221: the collector started before the WLAN AutoConfig service (the open fails with
    /// `ERROR_SERVICE_NOT_ACTIVE`); the source is absent, says why, and describes the connected interface once the
    /// service runs. Any other open failure is Unavailable.
    #[test]
    fn a_wlan_service_that_starts_later_is_picked_up() {
        let os = ScriptedWlan::default();
        *os.0.lock().unwrap() = vec![(1, WLAN_CONNECTED)];
        let running = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (o, r) = (os.clone(), running.clone());
        let mut p = Wifi::with_opener(Box::new(move || {
            if r.load(std::sync::atomic::Ordering::SeqCst) {
                Ok(Box::new(o.clone()) as Box<dyn WlanClient>)
            } else {
                Err(perfy_win::Error::Os {
                    api: "WlanOpenHandle",
                    kind: perfy_win::CodeKind::Win32,
                    code: 1062,
                })
            }
        }))
        .unwrap();
        let mut lane = Lane::new(&p);
        assert_eq!(lane.series, 0);
        let (r, _) = lane.tick(&mut p);
        match &r {
            Err(ProviderError::Absent { detail, .. }) => {
                assert!(detail.contains("WLAN AutoConfig service"), "{detail}")
            }
            other => panic!("{other:?}"),
        }
        running.store(true, std::sync::atomic::Ordering::SeqCst);
        let n = lane.ticks_to_first_rate(&mut p, u64::from(WATCH_TICKS) + 2);
        assert!(n.is_some(), "the interface was never described");
        assert_eq!(lane.series, 1);

        let refused = Wifi::with_opener(Box::new(|| {
            Err(perfy_win::Error::Os {
                api: "WlanOpenHandle",
                kind: perfy_win::CodeKind::Win32,
                code: 5,
            })
        }));
        assert!(matches!(refused, Err(ProviderError::Unavailable { .. })));
    }

    // --- os and hw tests -------------------------------------------------------------------------------

    /// A tick context at the current time, as nanoseconds since a process-wide base (QPC-like and monotonic).
    fn now() -> TickCtx {
        static BASE: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        let base = *BASE.get_or_init(Instant::now);
        TickCtx {
            tick: Timestamp::from_secs(0),
            qpc: QpcInstant(base.elapsed().as_nanos() as u64),
            qpc_frequency: 1_000_000_000,
        }
    }

    fn check_entries(n: usize, out: &FrameWriter) {
        let mut seen = HashSet::new();
        for &(i, v, _) in out.entries() {
            assert!(i < n, "index {i} outside describe()");
            assert!(seen.insert(i), "index {i} written twice");
            if let Some(v) = v {
                assert!(v.is_finite());
            }
        }
        assert_eq!(seen.len(), n, "every series gets an entry");
    }

    #[test]
    fn os_net_provider_samples_twice_with_an_invalid_first_rate() {
        let mut p = match NetIphlp::new() {
            Ok(p) => p,
            Err(ProviderError::Unavailable { reason, .. }) => {
                assert_eq!(reason, ReasonCode::NotPresent);
                return;
            }
            Err(e) => panic!("{e}"),
        };
        let descs = p.describe();
        assert_eq!(descs.len(), p.ifaces.len() * PER_IF);
        assert!(descs.iter().all(|d| d.key.entity.kind() == "net"));
        let keys: HashSet<_> = descs.iter().map(|d| d.key.clone()).collect();
        assert_eq!(keys.len(), descs.len());
        let mut out = FrameWriter::new();
        p.sample(&now(), &mut out).unwrap();
        check_entries(descs.len(), &out);
        for &(i, v, f) in out.entries() {
            if i % PER_IF < LINK_RX {
                assert!(v.is_none(), "first rate is invalid");
                assert!(f == SampleFlags::RESET || f == SampleFlags::SOURCE_ERROR);
            }
        }
        std::thread::sleep(Duration::from_millis(100));
        out.clear();
        p.sample(&now(), &mut out).unwrap();
        check_entries(descs.len(), &out);
        for &(_, v, _) in out.entries() {
            if let Some(v) = v {
                assert!(v >= 0.0);
            }
        }
    }

    #[test]
    fn os_wlan_provider_reports_plausible_rssi_or_is_unavailable() {
        let mut p = match Wifi::new() {
            Ok(p) => p,
            Err(ProviderError::Unavailable { .. }) => return,
            Err(e) => panic!("{e}"),
        };
        let n = p.describe().len();
        let mut out = FrameWriter::new();
        p.sample(&now(), &mut out).unwrap();
        check_entries(n, &out);
        for &(_, v, _) in out.entries() {
            if let Some(v) = v {
                assert!((-127.0..=0.0).contains(&v));
            }
        }
    }

    fn mean_sample_ms(p: &mut dyn Provider) -> f64 {
        let mut out = FrameWriter::new();
        p.sample(&now(), &mut out).unwrap();
        let mut total = Duration::ZERO;
        for _ in 0..5 {
            std::thread::sleep(Duration::from_millis(100));
            out.clear();
            let t = Instant::now();
            p.sample(&now(), &mut out).unwrap();
            total += t.elapsed();
        }
        total.as_secs_f64() * 1000.0 / 5.0
    }

    /// This machine: the connected Wi-Fi interface is described by both sources (same GUID), the down rows are
    /// not; both providers fit the budget.
    #[test]
    fn hw_wifi_interface_is_known_to_both_sources_and_fits_the_budget() {
        let mut p = NetIphlp::new().unwrap();
        let ms = mean_sample_ms(&mut p);
        eprintln!(
            "net iphlp: {} interfaces, sample {ms:.3} ms",
            p.ifaces.len()
        );
        assert!(ms < 20.0);
        std::thread::sleep(Duration::from_millis(500));
        let mut out = FrameWriter::new();
        p.sample(&now(), &mut out).unwrap();
        for n in 0..p.ifaces.len() {
            let v: Vec<String> = out
                .entries()
                .iter()
                .filter(|(i, _, _)| i / PER_IF == n)
                .map(|(_, v, _)| v.map_or("-".to_owned(), |v| format!("{v:.3e}")))
                .collect();
            eprintln!("net interface {n}: {}", v.join(" "));
        }
        let mut w = Wifi::new().unwrap();
        let ms = mean_sample_ms(&mut w);
        eprintln!("net wlan: {} interfaces, sample {ms:.3} ms", w.ifaces.len());
        assert!(ms < 20.0);
        let mut out = FrameWriter::new();
        w.sample(&now(), &mut out).unwrap();
        let rssi: Vec<Option<f64>> = out.entries().iter().map(|e| e.1).collect();
        eprintln!("net wlan rssi (dBm): {rssi:?}");
        let wired: HashSet<_> = p.ifaces.iter().map(|i| i.entity.clone()).collect();
        assert!(w.ifaces.iter().all(|(e, _)| wired.contains(e)));
        assert!(
            !w.ifaces.is_empty(),
            "the Wi-Fi interface is connected here"
        );
        // Every described interface is up: no always-zero rows (the card's extra ports are down).
        let table = net::interfaces().unwrap();
        for i in &p.ifaces {
            let row = table.iter().find(|t| t.guid == i.guid).unwrap();
            assert_eq!(row.oper_status, IF_OPER_STATUS_UP);
        }
        let present_down = table
            .iter()
            .filter(|t| keep(t) && t.oper_status != IF_OPER_STATUS_UP)
            .count();
        eprintln!(
            "net: {} described, {present_down} present hardware rows down",
            p.ifaces.len()
        );
    }

    // --- kind (item 419) ---------------------------------------------------------------------------------

    /// Item 419: an Ethernet interface over Ethernet is wired, an 802.11 interface or a wireless LAN medium is Wi-Fi
    /// (a wireless medium decides first), anything else is other.
    #[test]
    fn the_kind_follows_the_interface_type_and_the_physical_medium() {
        assert_eq!(kind(6, 14), Kind::Wired);
        assert_eq!(kind(71, 9), Kind::WiFi);
        assert_eq!(kind(71, 0), Kind::WiFi, "an 802.11 interface");
        assert_eq!(
            kind(6, 1),
            Kind::WiFi,
            "a wireless LAN driver that presents Ethernet"
        );
        assert_eq!(kind(6, 9), Kind::WiFi);
        assert_eq!(kind(6, 10), Kind::Other, "Bluetooth");
        assert_eq!(kind(6, 0), Kind::Other, "an unspecified medium");
        assert_eq!(kind(243, 8), Kind::Other, "mobile broadband");
        assert_eq!(
            kind(wifi_row(1, 0).if_type, wifi_row(1, 0).physical_medium),
            Kind::WiFi
        );
        assert_eq!(
            [Kind::Wired, Kind::WiFi, Kind::Other].map(Kind::text),
            ["wired", "wifi", "other"]
        );
    }

    /// AGENTS.md §15: values no interface row has (any type, any medium, negative media) are a kind, never a panic,
    /// and only the Ethernet type over the Ethernet medium is wired.
    #[test]
    fn any_type_and_medium_give_a_kind() {
        check("net-kind", 20_000, |rng, _| {
            let if_type = match rng.below(3) {
                0 => [6, 71, 0, 1, 24, 131, 243][rng.below(7) as usize],
                1 => u32::MAX - rng.below(4) as u32,
                _ => rng.below(u64::from(u32::MAX)) as u32,
            };
            let medium = match rng.below(3) {
                0 => [0, 1, 9, 10, 14, 19, -1][rng.below(7) as usize],
                1 => i32::MIN + rng.below(4) as i32,
                _ => rng.below(u64::from(u32::MAX)) as u32 as i32,
            };
            let k = kind(if_type, medium);
            let wired = if_type == 6 && medium == 14;
            if (k == Kind::Wired) != wired {
                return Err(format!("{if_type} {medium}: {k:?}"));
            }
            Ok(())
        });
    }

    /// This machine: every present hardware interface gets a kind; prints the kinds (no names).
    #[test]
    fn os_every_present_interface_gets_a_kind() {
        let table = net::interfaces().unwrap();
        let kinds: Vec<&str> = table
            .iter()
            .filter(|t| keep(t))
            .map(|t| kind(t.if_type, t.physical_medium).text())
            .collect();
        eprintln!("net kinds of the present hardware interfaces: {kinds:?}");
        assert!(kinds.iter().all(|k| ["wired", "wifi", "other"].contains(k)));
    }
}
