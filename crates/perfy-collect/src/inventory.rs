//! Inventory snapshots (docs/design/sensors.md section 12): display EDID facts, GPU BAR size and Resizable BAR
//! state, pagefile configuration, the `.wslconfig` content hash and the write access of non-administrators to
//! the machine PATH directories (advice D8), the adapter names of the GPUs and network interfaces (UIR-23, user
//! renamable network aliases escaped by `sanitize`), the drive letters of each disk's volumes and the disk that holds
//! Windows ([`disk_volume_items`]), and the platform facts of the day-0 advice ([`platform`]: SMBIOS
//! BIOS, board, processor and memory devices), the physical network adapters' descriptions, the platform PCI
//! devices and the USB devices of cooler and lighting makers ([`devices`], HRS-4, HRS-6, HRS-7). [`snapshot`] reads every source once and never fails: a source
//! that cannot be read gives a `<prefix>.error` item. [`spawn`] runs it on a thread of its own at start, hourly
//! and on request (resume, device change), and hands each snapshot to the store, which keeps it only when its
//! facts changed and writes a change event per key.
//!
//! Privacy: no serial number (the EDID and SMBIOS serial fields are never read), no SID of a local, domain or
//! Microsoft Entra ID account, no user name (user-profile folders in PATH entries are written `X:\Users\<user>\...`), and never the content
//! of `.wslconfig`, only its SHA-256.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::edid::{self, Edid};

#[path = "inventory_battery.rs"]
pub mod battery;
#[path = "inventory_devices.rs"]
pub mod devices;
#[path = "inventory_oemtool.rs"]
pub mod oemtool;
#[path = "inventory_platform.rs"]
pub mod platform;
use crate::providers::gpu_settle::{Gate, SLOW_INVENTORY};
use perfy_model::inventory::{self, Item, Snapshot};
use perfy_model::time::{Clock, Timestamp};
use perfy_win::netpath::{self, NotLocal};
use perfy_win::{display, pci, reg, secdesc, sha256, vendor, volume};
use std::os::windows::io::AsHandle;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::Duration;

/// Registry key of the machine environment (`Path`).
const ENVIRONMENT_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";
/// Registry key of the pagefile configuration (`PagingFiles`, `ExistingPageFiles`).
const MEMORY_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management";
/// Largest `.wslconfig` hashed.
const MAX_WSLCONFIG: usize = 1 << 20;
/// Interval between two scheduled snapshots.
pub const PERIOD: Duration = Duration::from_secs(3600);
/// Quiet time after a trigger before the snapshot, so a burst of device changes gives one snapshot.
pub const SETTLE: Duration = Duration::from_secs(2);
/// Longest wait after the first trigger of a burst (SG3A-F03): triggers that keep coming (an agent's facts that
/// alternate faster than [`SETTLE`]) cannot postpone the snapshot further.
pub const MAX_SETTLE: Duration = Duration::from_secs(30);
/// Shortest time between two snapshots that agent facts triggered (SG3AR-F02): an agent that toggles Game Mode or
/// another fact stores at most one snapshot per 10 minutes, and the latest facts go into the next allowed one.
pub const FACTS_INTERVAL: Duration = Duration::from_secs(600);

/// The pacing of the inventory thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pacing {
    /// Interval between two scheduled snapshots.
    pub period: Duration,
    /// Quiet time after the last trigger of a burst.
    pub settle: Duration,
    /// Longest wait after the first trigger of a burst.
    pub max_settle: Duration,
    /// Shortest time between two snapshots that agent facts triggered.
    pub facts_interval: Duration,
}

/// The production pacing: [`PERIOD`], [`SETTLE`], [`MAX_SETTLE`], [`FACTS_INTERVAL`].
pub const PACING: Pacing = Pacing {
    period: PERIOD,
    settle: SETTLE,
    max_settle: MAX_SETTLE,
    facts_interval: FACTS_INTERVAL,
};

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

/// The facts gathered so far (keys are built by this module, so an invalid one is a programming error and
/// is dropped by [`Snapshot::new`]'s caller).
#[derive(Debug, Default)]
pub struct Facts(Vec<Item>);

impl Facts {
    pub fn put(&mut self, key: &str, value: &str) {
        let value: String = value
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let mut end = value.len().min(inventory::MAX_VALUE);
        while !value.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        if let Ok(item) = Item::new(key, value.get(..end).unwrap_or_default()) {
            self.0.push(item);
        }
    }

    pub fn items(&self) -> &[Item] {
        &self.0
    }

    pub fn into_snapshot(self, taken_at: Timestamp) -> Snapshot {
        let mut items = self.0;
        items.truncate(inventory::MAX_ITEMS);
        Snapshot::new(taken_at, items).unwrap_or_else(|_| {
            Snapshot::new(taken_at, Vec::new()).unwrap_or_else(|_| unreachable!())
        })
    }
}

/// A byte size in binary units: whole GiB, else MiB (one decimal unless whole), else bytes below 1 MiB.
pub fn bytes_text(b: u64) -> String {
    if b != 0 && b.is_multiple_of(GIB) {
        format!("{} GiB", b / GIB)
    } else if b != 0 && b.is_multiple_of(MIB) {
        format!("{} MiB", b / MIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b as f64 / MIB as f64)
    } else {
        format!("{b} B")
    }
}

/// Millihertz as hertz with two decimals, rounded (as [`Edid::refresh_rates_mhz`]).
fn hz(mhz: u32) -> String {
    let centi = mhz.saturating_add(5) / 10;
    format!("{}.{:02}", centi / 100, centi % 100)
}

// --- Displays ---------------------------------------------------------------------------------------------

/// The items of display `index` from its EDID (`None`: the monitor has no EDID; `Some(None)`: it does not
/// parse).
pub fn display_items(facts: &mut Facts, index: usize, edid: Option<Option<&Edid>>) {
    let k = |name: &str| format!("display.{index}.{name}");
    let e = match edid {
        None => return facts.put(&k("edid"), "absent"),
        Some(None) => return facts.put(&k("edid"), "invalid"),
        Some(Some(e)) => e,
    };
    facts.put(
        &k("monitor"),
        &format!("{} {:04X}", e.manufacturer, e.product),
    );
    facts.put(&k("edid"), &format!("{}.{}", e.version, e.revision));
    if let Some(name) = &e.name {
        facts.put(&k("name"), name);
    }
    if let Some(t) = e.preferred {
        facts.put(
            &k("mode"),
            &format!("{}x{} {} Hz", t.width, t.height, hz(t.refresh_mhz)),
        );
    }
    let rates: Vec<String> = e.refresh_rates_mhz().into_iter().map(hz).collect();
    if !rates.is_empty() {
        facts.put(&k("refresh_rates"), &format!("{} Hz", rates.join(", ")));
    }
    if let Some(r) = e.range {
        facts.put(
            &k("vertical_range"),
            &format!("{}-{} Hz", r.v_min_hz, r.v_max_hz),
        );
    }
    facts.put(
        &k("vrr"),
        &match e.vrr_range() {
            Some((lo, hi)) => format!("{lo}-{hi} Hz"),
            None => "not advertised".to_owned(),
        },
    );
}

/// The monitors the last inventory read enumerated (item 223): the agent's connected displays are matched against
/// them without new device or registry reads on the caller's thread (the Advice request path has no wait limit).
static KNOWN_MONITORS: std::sync::Mutex<Option<Vec<display::Monitor>>> =
    std::sync::Mutex::new(None);

/// The monitors of the last successful inventory read, `None` before the first.
pub fn known_monitors() -> Option<Vec<display::Monitor>> {
    KNOWN_MONITORS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

fn displays(facts: &mut Facts) {
    match display::monitors() {
        Ok(monitors) => {
            *KNOWN_MONITORS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(monitors.clone());
            facts.put("display.count", &monitors.len().to_string());
            for (i, m) in monitors.iter().enumerate() {
                monitor_items(facts, i, &m.edid);
            }
        }
        Err(e) => facts.put("display.error", &e.to_string()),
    }
}

/// One display connected now, as the agent reports it (item 223): its monitor's instance id, the inventory value
/// of its connection (`built-in`, `HDMI`, ...) and whether it is virtual.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectedMonitor {
    pub instance_id: Option<String>,
    pub connection: &'static str,
    pub is_virtual: bool,
}

/// Item 223: the `display.*` items of the displays connected now, in the agent's order (primary first), from the
/// monitors the system knows (`known`, [`display::monitors`]): `display.count` counts them, each gets its
/// `display.<n>.connection` and, when its instance id is a known monitor, that monitor's EDID items. Virtual
/// displays are left out. `None` when nothing real is connected (a report taken while every monitor is off says
/// nothing of the PC's displays).
pub fn connected_display_items(
    connected: &[ConnectedMonitor],
    known: &[display::Monitor],
) -> Option<Vec<Item>> {
    let real: Vec<&ConnectedMonitor> = connected.iter().filter(|c| !c.is_virtual).collect();
    if real.is_empty() {
        return None;
    }
    let mut facts = Facts::default();
    facts.put("display.count", &real.len().to_string());
    for (i, c) in real.iter().enumerate() {
        facts.put(&format!("display.{i}.connection"), c.connection);
        let monitor = c.instance_id.as_deref().and_then(|id| {
            known
                .iter()
                .find(|m| m.instance_id.eq_ignore_ascii_case(id))
        });
        if let Some(m) = monitor {
            monitor_items(&mut facts, i, &m.edid);
        }
    }
    Some(facts.items().to_vec())
}

/// The items of monitor `index` from its EDID read: [`display_items`], or `display.<index>.error` when the EDID
/// could not be read, which says nothing of whether the monitor has one (BC-2840: it was `absent`).
pub fn monitor_items(facts: &mut Facts, index: usize, read: &perfy_win::Result<Option<Vec<u8>>>) {
    match read {
        Ok(bytes) => {
            let parsed = bytes.as_deref().map(edid::parse);
            display_items(facts, index, parsed.as_ref().map(Option::as_ref));
        }
        Err(e) => facts.put(&format!("display.{index}.error"), &e.to_string()),
    }
}

// --- GPUs -------------------------------------------------------------------------------------------------

/// The items of GPU `index`: device ids, dedicated VRAM, largest memory BAR and the Resizable BAR state (on
/// when one BAR maps the whole dedicated VRAM).
pub fn gpu_items(
    facts: &mut Facts,
    index: usize,
    ven_dev: Option<(u16, u16)>,
    vram: Option<u64>,
    largest_bar: Option<u64>,
) {
    let k = |name: &str| format!("gpu.{index}.{name}");
    if let Some((v, d)) = ven_dev {
        facts.put(&k("device"), &format!("{v:04X}:{d:04X}"));
    }
    if let Some(v) = vram {
        facts.put(&k("vram"), &bytes_text(v));
    }
    if let Some(b) = largest_bar {
        facts.put(&k("bar_max"), &bytes_text(b));
    }
    let state = match (vram, largest_bar) {
        (Some(v), Some(b)) if v > 0 && b >= v => "on",
        (Some(v), Some(_)) if v > 0 => "off",
        _ => "unknown",
    };
    facts.put(&k("resizable_bar"), state);
}

/// The classifier's facts of GPU `index` (analytics.md §3.1): discrete or integrated, the exact dedicated
/// segment size and the hardware-accelerated GPU scheduling state (`WDDM_2_7_CAPS` bit 1).
pub fn gpu_class_items(
    facts: &mut Facts,
    index: usize,
    kind: Option<&str>,
    dedicated: Option<u64>,
    hags: Option<bool>,
) {
    let k = |name: &str| format!("gpu.{index}.{name}");
    if let Some(kind) = kind {
        facts.put(&k("kind"), kind);
    }
    if let Some(d) = dedicated {
        facts.put(&k("dedicated_bytes"), &d.to_string());
    }
    if let Some(h) = hags {
        facts.put(&k("hags"), if h { "on" } else { "off" });
    }
}

/// The classifier's facts of the disks (analytics.md §3.1): model text (no serial number) and class, and the bus of
/// each disk (PG-03: `perfy_win::storage::bus_name` of its device descriptor, `usb` for an external drive).
pub fn disk_items(facts: &mut Facts, disks: &[(String, &str, &str)]) {
    facts.put("disk.count", &disks.len().to_string());
    for (i, (model, class, bus)) in disks.iter().enumerate() {
        facts.put(&format!("disk.{i}.model"), model);
        facts.put(&format!("disk.{i}.class"), class);
        facts.put(&format!("disk.{i}.bus"), bus);
    }
}

/// The volume letters of the disks (UI): `disk.N.volumes`, the drive letters of the volumes on disk `N`
/// (`disks[N]` holds its disk numbers) in letter order, `C: E:`, absent when it has none; `disk.N.system` = `yes`
/// on the disk(s) holding the Windows volume `system`, absent elsewhere. `volumes` gives each letter with the disk
/// numbers it occupies, so a spanned volume is listed on every disk it spans. Letters only: no label, serial
/// number, volume GUID or mounted-folder path.
pub fn disk_volume_items(
    facts: &mut Facts,
    disks: &[Vec<u32>],
    volumes: &[(u8, Vec<u32>)],
    system: Option<u8>,
) {
    for (i, numbers) in disks.iter().enumerate() {
        // The same letters as the disk's fill level (`disk.fill`, SSD-FILL).
        let letters = crate::providers::disk_fill::letters_on(numbers, volumes);
        if letters.is_empty() {
            continue;
        }
        let text: Vec<String> = letters
            .iter()
            .map(|l| format!("{}:", char::from(*l)))
            .collect();
        facts.put(&format!("disk.{i}.volumes"), &text.join(" "));
        if system.is_some_and(|s| letters.contains(&s)) {
            facts.put(&format!("disk.{i}.system"), "yes");
        }
    }
}

/// The disks of `disk_items` and their volume letters: the local volumes' disk numbers
/// (`perfy_win::volume`, zero-access handles, no privilege); a letter whose disks cannot be read is left out.
fn disks(facts: &mut Facts) {
    let disks = crate::providers::disk::disks();
    let classes: Vec<(String, &str, &str)> = disks
        .iter()
        .map(|d| (d.model.clone(), d.class, d.bus))
        .collect();
    disk_items(facts, &classes);
    let volumes: Vec<(u8, Vec<u32>)> = volume::local_drive_letters()
        .into_iter()
        .filter_map(|l| volume::disk_numbers(l).ok().map(|n| (l, n)))
        .collect();
    let numbers: Vec<Vec<u32>> = disks.into_iter().map(|d| d.numbers).collect();
    disk_volume_items(
        facts,
        &numbers,
        &volumes,
        volume::system_drive_letter().ok(),
    );
}

/// `WDDM_2_7_CAPS` bit 1: hardware-accelerated GPU scheduling enabled.
const HAGS_ENABLED: u32 = 1 << 1;

/// What the inventory reads of one GPU ([`gpus`]), the input of [`gpu_facts`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuRead {
    /// `gpu/<PnP instance id>`: the order of the `gpu.N` indices.
    pub entity: perfy_model::identity::EntityKey,
    pub ven_dev: Option<(u16, u16)>,
    /// The dedicated segment size in bytes.
    pub vram: Option<u64>,
    /// The largest memory range (BAR) of the device in bytes.
    pub largest_bar: Option<u64>,
    /// `discrete`, `integrated` or `unknown` ([`platform::gpu_kind`]).
    pub kind: Option<&'static str>,
    /// Hardware-accelerated GPU scheduling enabled.
    pub hags: Option<bool>,
    /// The adapter name as the driver registers it.
    pub name: Option<String>,
}

/// `gpu.count` and the `gpu.N.*` facts of the GPUs of one enumeration, indexed in the order of their entity keys
/// (their PnP instance ids, stable across boots). An adapter that leaves the list moves the GPUs after it down one
/// index, as a compute-only adapter that passed the GPU filter before NPU-EXCLUDE does once after the upgrade;
/// Advice pairs devices by identity, not by index (#85).
pub fn gpu_facts(facts: &mut Facts, gpus: &[GpuRead]) {
    let mut sorted: Vec<&GpuRead> = gpus.iter().collect();
    sorted.sort_by(|a, b| a.entity.as_str().cmp(b.entity.as_str()));
    facts.put("gpu.count", &sorted.len().to_string());
    for (i, g) in sorted.iter().enumerate() {
        gpu_items(facts, i, g.ven_dev, g.vram, g.largest_bar);
        gpu_class_items(facts, i, g.kind, g.vram, g.hags);
        gpu_name_item(facts, i, g.name.as_deref());
    }
}

/// The start of `gpu.error` when the GPU part was not read because the D3DKMT calls settle after a slow or failed
/// call (item 261), or because its own enumeration failed or was slow and started that settle time: the inventory
/// thread puts the GPU part it read last in its place, and reads the snapshot again after the settle time
/// (`GpuKeep`).
pub const GPU_NOT_READ: &str = "not read yet: the D3DKMT calls settle after a slow or failed call";

/// The start of `gpu.error` in the snapshots that carry the GPU part read last once the retries of an episode
/// ([`GPU_RETRIES`], [`GPU_RETRY_WINDOW`]) have ended without reading it (`GpuKeep`): followed by the time of that
/// read (UTC), why the part was not read since (the error of the last failed enumeration, or [`GPU_SETTLING`]),
/// and [`GPU_KEPT`]. Removed by the first snapshot that reads the GPU part.
pub const GPU_STALE: &str = "not read since";
/// The reason in a [`GPU_STALE`] text when no enumeration failed with an error (the settle times kept it from
/// being made).
const GPU_SETTLING: &str = "the D3DKMT calls kept settling after a slow or failed call";
/// The end of a [`GPU_STALE`] text.
const GPU_KEPT: &str = "the GPU facts are those of that read";

/// The key family of the GPU part (`gpu.count`, `gpu.error`, `gpu.N.*`).
const GPU_FAMILY: [&str; 1] = ["gpu"];

/// Snapshots taken again after one whose GPU part was not read, before the GPU part is left to the next scheduled
/// or triggered snapshot (BC-91). Each is taken at the end of a settle time of the D3DKMT calls, which the gate
/// doubles after each slow or failed call (10, 20, 40 s): three cover about 70 s of a driver that keeps failing,
/// several times the recovery of a driver reset (a few seconds), as the temperature provider's `CANDIDATE_TRIES`
/// leaves a new GPU after a bounded number of reads.
pub const GPU_RETRIES: u32 = 3;
/// The longest time after the first snapshot of an episode whose GPU part was not read during which it is taken
/// again; the snapshot held back meanwhile (`GpuKeep`) is sunk at this bound at the latest. A retry that finds a
/// settle time running waits for its end and does not count as one of [`GPU_RETRIES`]: a gate that settles again
/// and again (a GPU whose temperature read is slow every time starts the next settle time at its first read after
/// one) is bounded here. Five minutes hold the three retries at the gate's longest settle time (60 s each) with
/// room for settle times started by the other D3DKMT callers; a first inventory held that long is still taken
/// within the first minutes of the service.
pub const GPU_RETRY_WINDOW: Duration = Duration::from_secs(300);
/// A retry is due this long after the end of the settle time: before the temperature provider's next read (once
/// a second), which on a GPU whose read is slow every time starts the next settle time.
pub const GPU_RETRY_MARGIN: Duration = Duration::from_millis(50);

/// The wait before a snapshot is taken again after one whose enumeration listed fewer GPUs than the GPU part read
/// last (item 471, BC-3261: an adapter leaves the D3DKMT list while its driver is replaced; the stored changes of
/// a driver install show `gpu.count` 1, 0, then 1 again 3 s later). The gap of that install and the stop and start
/// of a device whose driver is replaced (seconds) end within one wait, so one retry usually ends the episode; it
/// is also the gate's first settle time (`gpu_settle::BASE`), so a temperature read that failed when the adapter
/// left is usually over its settle time by then. A retry that finds a settle time running waits for its end
/// plus [`GPU_RETRY_MARGIN`].
pub const GPU_FEWER_DELAY: Duration = Duration::from_secs(10);
/// Snapshots taken again in an episode of fewer GPUs listed: the one that still lists fewer GPUs at the last is
/// sunk as it is. Three, [`GPU_FEWER_DELAY`] apart, keep the GPU facts 30 s, ten times the gap observed, and record
/// a real removal (a GPU disabled or unplugged) 30 s late.
pub const GPU_FEWER_RETRIES: u32 = 3;
/// The longest time after the first snapshot of an episode of fewer GPUs listed during which the GPU part read
/// last is kept: it bounds the retries that wait for settle times and the snapshots that device changes keep
/// taking. A snapshot that lists fewer GPUs after it is sunk as it is, so a removal is recorded within a minute
/// whenever the GPU part can be read; when the reads since failed or were not made, the listing the episode saw
/// last is carried from the bound on (review R471-F4).
pub const GPU_FEWER_WINDOW: Duration = Duration::from_secs(60);

/// The GPU part through `gate` ([`gpus`]): `read` (the enumeration and the queries of each GPU) is made unless a
/// settle time runs, and one that fails or takes longer than [`SLOW_INVENTORY`] starts one. A part not read is
/// `gpu.error` starting with [`GPU_NOT_READ`], with the error when the read failed.
pub fn gpu_part(
    facts: &mut Facts,
    gate: &Gate,
    read: impl FnOnce() -> Result<Vec<GpuRead>, perfy_win::Error>,
) {
    match gate.call(SLOW_INVENTORY, read) {
        Some(Ok(reads)) => gpu_facts(facts, &reads),
        Some(Err(e)) => facts.put("gpu.error", &format!("{GPU_NOT_READ}: {e}")),
        None => facts.put("gpu.error", GPU_NOT_READ),
    }
}

/// Whether `snapshot` holds a GPU part not read for a settle time ([`GPU_NOT_READ`]).
pub fn gpu_not_read(snapshot: &Snapshot) -> bool {
    snapshot
        .get("gpu.error")
        .is_some_and(|e| e.starts_with(GPU_NOT_READ))
}

/// The GPUs of the D3DKMT inventory (compute-only adapters are not GPUs: NPU-EXCLUDE), through the settle gate of
/// the D3DKMT calls ([`gpu_part`]).
fn gpus(facts: &mut Facts) {
    gpu_part(facts, Gate::global(), || {
        crate::providers::gpu::inventory().map(|found| gpu_reads(&found))
    });
}

/// What the inventory reads of each GPU of `found` (D3DKMT queries of its adapter, and its PCI memory ranges).
fn gpu_reads(found: &crate::providers::gpu::Inventory) -> Vec<GpuRead> {
    found
        .gpus
        .iter()
        .map(|g| {
            let instance = g
                .adapter
                .pnp_key(0)
                .ok()
                .map(|key| perfy_win::d3dkmt::instance_id_from_key(&key).to_owned());
            GpuRead {
                entity: g.entity.clone(),
                ven_dev: instance.as_deref().and_then(pci::parse_ven_dev),
                vram: g.adapter.segment_sizes().ok().map(|s| s.dedicated_video),
                largest_bar: instance
                    .as_deref()
                    .and_then(|id| pci::locate(id).ok())
                    .and_then(|node| pci::memory_ranges(node).ok())
                    .and_then(|ranges| ranges.iter().map(|r| r.len).max()),
                // One kind for the advisor and the classifier: hybrid flags, else the non-local budget (M2b.25).
                kind: Some(platform::gpu_kind(
                    g.adapter.adapter_type().ok(),
                    g.adapter.segment_group_sizes(0).ok().map(|s| s.non_local),
                )),
                hags: g
                    .adapter
                    .wddm_2_7_caps()
                    .ok()
                    .map(|c| c & HAGS_ENABLED != 0),
                name: g.adapter.adapter_name().ok(),
            }
        })
        .collect()
}

/// The name of GPU `index` as its driver registers it (UIR-23), escaped (`sanitize::text`) and cut to 256 bytes;
/// nothing when it is unknown or blank.
pub fn gpu_name_item(facts: &mut Facts, index: usize, name: Option<&str>) {
    if let Some(name) = name.map(str::trim).filter(|n| !n.is_empty()) {
        facts.put(
            &format!("gpu.{index}.name"),
            &perfy_model::sanitize::text(name, 256),
        );
    }
}

// --- Network interfaces -----------------------------------------------------------------------------------

/// One network interface of the inventory ([`net_items`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetInterface {
    /// `net/{guid}`, the join key of the `net` series.
    pub entity: String,
    /// The user's name of the interface.
    pub alias: String,
    /// Its kind (item 419, `providers::net::kind`).
    pub kind: crate::providers::net::Kind,
    /// Whether it is a hardware interface (`MIB_IF_ROW2` `HardwareInterface`, HRS-4): only a physical adapter's
    /// description is written.
    pub physical: bool,
    /// The driver's description of the adapter (`MIB_IF_ROW2::Description`, HRS-4): free text from a driver.
    pub description: String,
    /// Its highest link speed in Mbit/s from its driver's speed list ([`speed_max_mbps`]); `None` when the driver
    /// lists none, for a Wi-Fi interface (not read), or when the list could not be read (`error`).
    pub speed_max: Option<u64>,
    /// Why the speed list could not be read.
    pub error: Option<String>,
}

/// The network interfaces of the `net` provider (present hardware interfaces, one per GUID) with their entity
/// key and alias (UIR-23): `net.count`, then `net.N.entity` (`net/{guid}`, the join key of the `net` series) and
/// `net.N.alias`. The alias is the user's free text: escaped (`sanitize::text`) and cut to 256 bytes. A redacted
/// `perfy report` replaces both values of its change events by `<interface-alias>` (`perfy/src/cli/redact.rs`,
/// CR-R10-F01); exports carry no alias (an interface is named by its position, `net/0`). The UI shows it.
///
/// Item 419 (D19's inputs): `net.N.kind` (`wired`, `wifi` or `other`, `providers::net::kind`), `net.N.speed_max`
/// (`<n> Mbit/s`, the highest speed of the driver's speed list, [`speed_max_mbps`]; absent when the driver lists
/// none or it is not read) and `net.N.error` when that list could not be read.
///
/// HRS-4 (the hardware report): `net.N.physical` (`yes` when the driver sets `HardwareInterface` and the adapter's
/// device sits on the PCI or USB bus, else `no`, [`net_list`]) and, for a physical adapter only, `net.N.description`
/// (the driver's text, control characters removed and cut to 96 bytes). Virtual interfaces are not listed: they are
/// counted by [`net_virtual_item`], never named.
pub fn net_items(facts: &mut Facts, interfaces: &[NetInterface]) {
    facts.put("net.count", &interfaces.len().to_string());
    for (i, n) in interfaces.iter().enumerate() {
        facts.put(&format!("net.{i}.entity"), &n.entity);
        let alias = n.alias.trim();
        if !alias.is_empty() {
            facts.put(
                &format!("net.{i}.alias"),
                &perfy_model::sanitize::text(alias, 256),
            );
        }
        facts.put(&format!("net.{i}.kind"), n.kind.text());
        facts.put(
            &format!("net.{i}.physical"),
            if n.physical { "yes" } else { "no" },
        );
        // A virtual adapter's description can name the software it belongs to (a VPN, for example): not written.
        if n.physical
            && let Some(description) = devices::clean_name(&n.description)
        {
            facts.put(&format!("net.{i}.description"), &description);
        }
        if let Some(mbps) = n.speed_max {
            facts.put(&format!("net.{i}.speed_max"), &format!("{mbps} Mbit/s"));
        }
        if let Some(e) = &n.error {
            facts.put(&format!("net.{i}.error"), e);
        }
    }
}

/// `IfOperStatusNotPresent` (`IF_OPER_STATUS`): the interface's device is gone.
const OPER_NOT_PRESENT: i32 = 6;
/// The IANA `ifType` of the software loopback interface.
const IF_TYPE_LOOPBACK: u32 = 24;

/// The enumerators of the buses that carry a network adapter's hardware: a device on one of them is physical.
/// A software device (`SWD`: Windows' WAN miniports, `ROOT`: a VPN's or a hypervisor's adapter, `BTH`) is not.
pub const PHYSICAL_BUSES: [&str; 2] = ["PCI", "USB"];
/// The enumerator of the software devices Windows creates itself (the WAN miniports): not counted as virtual
/// adapters of the user's software (R430-F05).
const SOFTWARE_ENUMERATOR: &str = "SWD";

/// Where a network interface's device sits, read from the registry (R430-F01, R430-F02).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetDevice {
    /// The enumerator of the device's instance id, upper case: `PCI`, `USB`, `SWD`, `ROOT`, `BTH`. `None` when it
    /// could not be read. The instance id itself is not kept.
    pub enumerator: Option<String>,
    /// Whether the interface is the primary port of its device: its GUID is the `NetCfgInstanceId` of the device's
    /// driver key. `Some(false)`: another port of the same device (a Wi-Fi card's extra ports have GUIDs of their
    /// own and share its driver key). `None` when it could not be read.
    pub primary: Option<bool>,
}

/// An enumerator name as the registry writes it: 1 to 16 letters, digits and underscores.
fn enumerator_of(instance: &str) -> Option<String> {
    let first = instance.split('\\').next()?;
    let ok = (1..=16).contains(&first.len())
        && first
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_');
    ok.then(|| first.to_ascii_uppercase())
}

/// The device of the network interface `guid` (lower case, without braces) as `read` shows it (`HKEY_LOCAL_MACHINE`
/// subkey and value name): the interface's connection key gives the device's instance id (checked by
/// [`instance_path`]; only its enumerator is kept), the device key its `Driver`, and that driver key its
/// `NetCfgInstanceId`. A value that is absent or cannot be read leaves its part `None`, never an error: a
/// device that cannot be placed is not named, and the adapter stays listed.
pub fn net_device(read: RegRead<'_>, guid: &str) -> NetDevice {
    let connection =
        format!(r"SYSTEM\CurrentControlSet\Control\Network\{NET_CLASS}\{{{guid}}}\Connection");
    let Some(instance) = read(&connection, "PnPInstanceId").ok().and_then(single) else {
        return NetDevice::default();
    };
    let Some(instance) = instance_path(&instance) else {
        return NetDevice::default();
    };
    let enumerator = enumerator_of(instance);
    let primary = read(
        &format!(r"SYSTEM\CurrentControlSet\Enum\{instance}"),
        "Driver",
    )
    .ok()
    .and_then(single)
    .and_then(|d| driver_key(&d))
    .and_then(|d| {
        read(
            &format!(r"SYSTEM\CurrentControlSet\Control\Class\{d}"),
            "NetCfgInstanceId",
        )
        .ok()
        .and_then(single)
    })
    .map(|cfg| cfg.trim_matches(['{', '}']).eq_ignore_ascii_case(guid));
    NetDevice {
        enumerator,
        primary,
    }
}

/// How many virtual network interfaces this PC has now (HRS-4): rows without the `HardwareInterface` flag, that are
/// not a filter driver's binding to an adapter (`FilterInterface`), whose device is present, one per interface GUID,
/// leaving out the loopback interface and the software devices Windows creates (`SWD`: the WAN miniports, found
/// by their enumerator, never by their text, R430-F05). `enumerator` gives an interface's, by its GUID text. They
/// are counted, never named: a virtual adapter's description can name the software it belongs to (a VPN, for
/// example).
pub fn virtual_interfaces(
    rows: &[perfy_win::net::Described],
    enumerator: &dyn Fn(&str) -> Option<String>,
) -> usize {
    let mut seen: Vec<u128> = Vec::new();
    for d in rows {
        let r = &d.interface;
        let counted = !r.hardware
            && !d.filter
            && r.oper_status != OPER_NOT_PRESENT
            && r.if_type != IF_TYPE_LOOPBACK
            && !seen.contains(&r.guid);
        if counted
            && enumerator(&crate::providers::net::guid_text(r.guid))
                .is_none_or(|e| e != SOFTWARE_ENUMERATOR)
        {
            seen.push(r.guid);
        }
    }
    seen.len()
}

/// `net.virtual_count`: the virtual interfaces of [`virtual_interfaces`].
pub fn net_virtual_item(facts: &mut Facts, count: usize) {
    facts.put("net.virtual_count", &count.to_string());
}

/// The device setup class of network adapters (`GUID_DEVCLASS_NET`), whose driver keys hold the standardized INF
/// keywords.
const NET_CLASS: &str = "{4d36e972-e325-11ce-bfc1-08002be10318}";
/// The longest device instance id (`MAX_DEVICE_ID_LEN`, cfgmgr32.h).
const MAX_DEVICE_ID: usize = 200;
/// The speeds of the enumerated values of the standardized `*SpeedDuplex` keyword, Mbit/s (Microsoft Learn,
/// "Enumeration keywords", updated 2025-07-23, read 2026-11-23): 1 and 2 are 10 Mbps half and full duplex, 3 and 4
/// 100 Mbps, 5 and 6 1.0 Gbps, 7 10 Gbps, 8 20 Gbps, 9 40 Gbps and 10 100 Gbps full duplex; 0 is Auto Negotiation.
const SPEED_DUPLEX: [(&str, u64); 10] = [
    ("1", 10),
    ("2", 10),
    ("3", 100),
    ("4", 100),
    ("5", 1_000),
    ("6", 1_000),
    ("7", 10_000),
    ("8", 20_000),
    ("9", 40_000),
    ("10", 100_000),
];
/// The values given directly in Mbit/s that are looked for: "Speed values that are not specifically defined already
/// with enumerated values of 0 through 10 may be set as a number that is the value directly in Mbps", at least 1 000
/// (the same page). The registry module reads named values only, so the Ethernet rates of IEEE 802.3 from 1 Gbit/s
/// to 800 Gbit/s are looked for by name; a driver that lists another number is read without it (its highest speed
/// is then never above the one it lists).
const SPEED_DIRECT: [u64; 11] = [
    1_000, 2_500, 5_000, 10_000, 25_000, 40_000, 50_000, 100_000, 200_000, 400_000, 800_000,
];

/// A device instance id that can name its key under `Enum`: 1 to [`MAX_DEVICE_ID`] printable ASCII characters
/// without a backslash at either end or two in a row (a registry path, never another root).
fn instance_path(id: &str) -> Option<&str> {
    let ok = !id.is_empty()
        && id.len() <= MAX_DEVICE_ID
        && id.bytes().all(|b| b.is_ascii_graphic())
        && !id.starts_with('\\')
        && !id.ends_with('\\')
        && !id.contains("\\\\");
    ok.then_some(id)
}

/// A driver key name of the network class (`{4d36e972-...}\0001`): the class GUID, a backslash and 4 or 5 digits.
fn driver_key(name: &str) -> Option<String> {
    let (class, number) = name.split_once('\\')?;
    let ok = class.eq_ignore_ascii_case(NET_CLASS)
        && (4..=5).contains(&number.len())
        && number.bytes().all(|b| b.is_ascii_digit());
    ok.then(|| format!("{NET_CLASS}\\{number}"))
}

/// The one string of a registry value read as `REG_SZ` (`None` when absent, empty or a list).
fn single(value: Option<Vec<String>>) -> Option<String> {
    match value.as_deref() {
        Some([one]) if !one.trim().is_empty() => Some(one.trim().to_owned()),
        _ => None,
    }
}

/// The beginning of every `net.N.error` of the speed list ([`speed_max_mbps`]).
pub const SPEED_NOT_READ: &str = "speed list not read";

/// A read of a string value of `HKEY_LOCAL_MACHINE` (subkey, value name), as `perfy_win::reg::hklm_strings` gives it.
pub type RegRead<'a> = &'a dyn Fn(&str, &str) -> Result<Option<Vec<String>>, perfy_win::Error>;

/// Item 419 (D19): the highest link speed in Mbit/s that the driver of the network interface `guid` (lower case,
/// without braces) lists in its standardized `*SpeedDuplex` keyword, read with `read` (`HKEY_LOCAL_MACHINE` subkey,
/// value name; `perfy_win::reg::hklm_strings`). The device INF "should list only the settings that the associated
/// device supports" (Microsoft Learn, "Enumeration keywords"), so the highest listed speed is the adapter's highest.
/// The driver key is found from the interface's connection key (`PnPInstanceId`) and the device's `Driver` value,
/// each checked before it names a key ([`instance_path`], [`driver_key`]); the instance id is used for that lookup
/// only and never kept or written. `Ok(None)`: no connection key or `Driver` value (not a device Windows set up as an
/// adapter), or no listed speed (no `*SpeedDuplex` keyword, or Auto Negotiation alone). An error starts with
/// [`SPEED_NOT_READ`]: a read that failed (its text names the API and the code, never a path) or a value that cannot
/// name a key (not repeated).
pub fn speed_max_mbps(read: RegRead<'_>, guid: &str) -> Result<Option<u64>, String> {
    let failed = |what: &str, e: perfy_win::Error| format!("{SPEED_NOT_READ}: {what}: {e}");
    let connection =
        format!(r"SYSTEM\CurrentControlSet\Control\Network\{NET_CLASS}\{{{guid}}}\Connection");
    let Some(instance) = read(&connection, "PnPInstanceId")
        .map_err(|e| failed("the adapter's connection key", e))
        .map(single)?
    else {
        return Ok(None);
    };
    let instance = instance_path(&instance)
        .ok_or_else(|| format!("{SPEED_NOT_READ}: the adapter's device id is malformed"))?;
    let device = format!(r"SYSTEM\CurrentControlSet\Enum\{instance}");
    let Some(driver) = read(&device, "Driver")
        .map_err(|e| failed("the adapter's device key", e))
        .map(single)?
    else {
        return Ok(None);
    };
    let driver = driver_key(&driver).ok_or_else(|| {
        format!("{SPEED_NOT_READ}: the adapter's driver key is not a network adapter's")
    })?;
    let list =
        format!(r"SYSTEM\CurrentControlSet\Control\Class\{driver}\Ndi\Params\*SpeedDuplex\enum");
    let direct: Vec<(String, u64)> = SPEED_DIRECT.iter().map(|m| (m.to_string(), *m)).collect();
    let mut highest: Option<u64> = None;
    for (name, mbps) in SPEED_DUPLEX
        .iter()
        .map(|(n, m)| (*n, *m))
        .chain(direct.iter().map(|(n, m)| (n.as_str(), *m)))
    {
        if read(&list, name)
            .map_err(|e| failed("the driver's speed list", e))?
            .is_some()
        {
            highest = Some(highest.map_or(mbps, |h| h.max(mbps)));
        }
    }
    Ok(highest)
}

/// The network interfaces of the inventory from the rows of the interface table, `read` being the registry: the
/// present hardware interfaces, one per device (R430-F02: the other ports of a Wi-Fi card, whose GUIDs differ from
/// its device's `NetCfgInstanceId`, are left out), each `physical` only when the driver sets `HardwareInterface`
/// and the device sits on a hardware bus ([`PHYSICAL_BUSES`], R430-F01: a driver's own flag is not enough to
/// name an adapter), and the count of the virtual interfaces ([`virtual_interfaces`]).
pub fn net_list(
    named: &[perfy_win::net::Described],
    read: RegRead<'_>,
) -> (Vec<NetInterface>, usize) {
    let mut kept: Vec<NetInterface> = Vec::new();
    for described in named
        .iter()
        .filter(|d| crate::providers::net::keep(&d.interface))
    {
        let (iface, alias) = (&described.interface, &described.alias);
        let guid = crate::providers::net::guid_text(iface.guid);
        let Ok(entity) = perfy_model::identity::EntityKey::net(&guid) else {
            continue;
        };
        if kept.iter().any(|k| k.entity == entity.as_str()) {
            continue;
        }
        let device = net_device(read, &guid);
        if device.primary == Some(false) {
            continue;
        }
        let physical = iface.hardware
            && device
                .enumerator
                .as_deref()
                .is_some_and(|e| PHYSICAL_BUSES.contains(&e));
        let kind = crate::providers::net::kind(iface.if_type, iface.physical_medium);
        // A Wi-Fi driver has no `*SpeedDuplex` keyword: its list is not read.
        let (speed_max, error) = if kind == crate::providers::net::Kind::WiFi {
            (None, None)
        } else {
            match speed_max_mbps(read, &guid) {
                Ok(s) => (s, None),
                Err(e) => (None, Some(e)),
            }
        };
        kept.push(NetInterface {
            entity: entity.as_str().to_owned(),
            alias: alias.clone(),
            kind,
            physical,
            description: described.description.clone(),
            speed_max,
            error,
        });
    }
    kept.sort_by(|a, b| a.entity.cmp(&b.entity).then(a.alias.cmp(&b.alias)));
    let virtuals = virtual_interfaces(named, &|guid| net_device(read, guid).enumerator);
    (kept, virtuals)
}

fn nets(facts: &mut Facts) {
    let named = match perfy_win::net::interfaces_described() {
        Ok(named) => named,
        Err(e) => return facts.put("net.error", &e.to_string()),
    };
    let (kept, virtuals) = net_list(&named, &|key, value| reg::hklm_strings(key, value));
    net_items(facts, &kept);
    net_virtual_item(facts, virtuals);
}

// --- Pagefile ---------------------------------------------------------------------------------------------

/// The pagefile mode of the `PagingFiles` entries: `?:\pagefile.sys` is "automatic" (every drive, system
/// managed), `<path> 0 0` "system managed", `<path> <initial MB> <maximum MB>` "custom"; no entry is "none".
pub fn pagefile_mode(entries: &[String]) -> &'static str {
    let entries: Vec<&str> = entries
        .iter()
        .map(|e| e.trim())
        .filter(|e| !e.is_empty())
        .collect();
    if entries.is_empty() {
        return "none";
    }
    if entries.iter().any(|e| e.starts_with("?:")) {
        return "automatic";
    }
    let system_managed = entries.iter().all(|e| {
        let sizes: Vec<&str> = e.split_whitespace().skip(1).collect();
        sizes.is_empty() || sizes.iter().all(|s| *s == "0")
    });
    if system_managed {
        "system managed"
    } else {
        "custom"
    }
}

fn pagefile(facts: &mut Facts) {
    match reg::hklm_strings(MEMORY_KEY, "PagingFiles") {
        Ok(entries) => {
            let entries = entries.unwrap_or_default();
            facts.put("pagefile.mode", pagefile_mode(&entries));
            let listed: Vec<&str> = entries
                .iter()
                .map(|e| e.trim())
                .filter(|e| !e.is_empty())
                .collect();
            facts.put("pagefile.config", &listed.join("; "));
        }
        Err(e) => facts.put("pagefile.error", &e.to_string()),
    }
    if let Ok(Some(existing)) = reg::hklm_strings(MEMORY_KEY, "ExistingPageFiles") {
        let files: Vec<String> = existing
            .iter()
            .map(|e| e.trim().trim_start_matches(r"\??\").to_owned())
            .filter(|e| !e.is_empty())
            .collect();
        facts.put("pagefile.files", &files.join("; "));
    }
}

// --- bounded file reads ------------------------------------------------------------------------------------

/// Longest wait for one file read of a snapshot (R14-F01: an opportunistic lock that another process holds on the
/// file makes the open wait until that process acknowledges the break, which a user's process may never do; the
/// inventory thread, which a service stop joins, must not wait with it).
pub const FILE_WAIT: Duration = Duration::from_secs(5);
/// Most file reads of one source left waiting at once (each on a thread of its own); further reads of that source
/// are skipped meanwhile.
pub const MAX_WAITING_READS: usize = 1;

/// The places of one kind of bounded read ([`wait_for`]): how many reads of the kind were started on a worker and
/// have not ended, and how many may wait at once. A read that never returns keeps its place until the process ends,
/// so each source of reads has places of its own: the `.wslconfig` read ([`WSLCONFIG_READS`]), the driver image
/// reads ([`DRIVER_IMAGE_READS`]), the OEM tool reads ([`OEM_TOOL_READS`]) and the battery reads
/// (`battery::BATTERY_READS`). A stuck battery driver, or a user's oplock on `.wslconfig` that is never
/// acknowledged, then holds the places of its own source only (N4-W2C-02, W2CR-F01, BC-2701).
#[derive(Debug)]
pub struct Places {
    waiting: AtomicUsize,
    max: usize,
}

impl Places {
    /// At most `max` reads of the kind waiting at once.
    pub const fn new(max: usize) -> Places {
        Places {
            waiting: AtomicUsize::new(0),
            max,
        }
    }

    /// Reads of the kind started on a worker and not ended yet.
    pub fn waiting(&self) -> usize {
        self.waiting.load(Ordering::SeqCst)
    }
}

/// The places of the `.wslconfig` read, in the interactive user's profile ([`wslconfig_value`]).
pub static WSLCONFIG_READS: Places = Places::new(MAX_WAITING_READS);
/// Places of the driver image reads: two, one for each thread that reads the X3D driver's version (the inventory
/// snapshot and the Advice refresh, `refresh_volatile`), so that a refresh during a snapshot still reads it (W2S-F02).
pub const MAX_WAITING_DRIVER_IMAGE_READS: usize = 2;
/// The places of the driver image reads (`platform`: the X3D driver's file version).
pub static DRIVER_IMAGE_READS: Places = Places::new(MAX_WAITING_DRIVER_IMAGE_READS);
/// The places of the OEM tool image reads (`oemtool::probe_file`).
pub static OEM_TOOL_READS: Places = Places::new(MAX_WAITING_READS);

/// One file read of a snapshot.
#[derive(Debug, PartialEq, Eq)]
pub enum FileRead {
    /// No such file.
    Absent,
    /// The whole file (at most the read's limit).
    Bytes(Vec<u8>),
    /// Larger than the read's limit.
    TooLarge,
    /// A folder.
    NotAFile,
    /// Something is at the path but was not read: a reparse point, a second link, another final path, an open
    /// refused as access denied or as a sharing or lock violation, or an error after the open.
    Refused(String),
    /// Nothing is known of the file: the read did not run, did not end, or the open failed without showing that a
    /// file is there (BC-2840).
    NotRead(NotRead),
}

/// Why a file read tells nothing of the file (BC-2840): neither that a file is there nor that none is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotRead {
    /// Not done within the wait (the read is left to end on its own).
    TimedOut,
    /// Every place of the source is held by an earlier read still waiting ([`MAX_WAITING_READS`]): it did not run.
    Busy,
    /// No worker thread could run it, or it ended without a result (it panicked).
    Thread(String),
    /// Not a plain absolute drive path: never opened.
    InvalidPath(&'static str),
    /// The open failed with an error other than not found, access denied, or a sharing or lock violation (a drive
    /// that is not ready, for example).
    Open(String),
}

impl NotRead {
    /// The reason in words, for an `<source>.error` fact.
    pub fn text(&self) -> String {
        match self {
            NotRead::TimedOut => format!("not read within {} s", FILE_WAIT.as_secs()),
            NotRead::Busy => "an earlier read of the same kind is still waiting".to_owned(),
            NotRead::Thread(e) => format!("read thread: {e}"),
            NotRead::InvalidPath(why) => format!("invalid path: {why}"),
            NotRead::Open(e) => format!("open: {e}"),
        }
    }
}

impl From<Waited> for NotRead {
    fn from(w: Waited) -> NotRead {
        match w {
            Waited::TimedOut => NotRead::TimedOut,
            Waited::Busy => NotRead::Busy,
            Waited::Thread(e) => NotRead::Thread(e),
        }
    }
}

use perfy_win::fsobj::OPEN_ERRORS_OF_A_FILE_THERE;

/// The read of a file whose `std::fs` open failed with `e`: `Absent` when not found, `Refused` when the error shows
/// a file there, `NotRead` otherwise (BC-2840).
pub fn open_failure(e: &std::io::Error) -> FileRead {
    match e.raw_os_error().and_then(|c| u32::try_from(c).ok()) {
        Some(2 | 3) => FileRead::Absent,
        Some(c) if OPEN_ERRORS_OF_A_FILE_THERE.contains(&c) => FileRead::Refused(e.to_string()),
        _ => FileRead::NotRead(NotRead::Open(e.to_string())),
    }
}

/// Runs `read` on a worker thread and waits at most `wait` for it; a read still blocked then is left to end on its
/// own (its thread holds only the file handle it waits for). The read takes a place of its source's `places`.
pub fn read_with_wait(
    places: &'static Places,
    wait: Duration,
    read: impl FnOnce() -> FileRead + Send + 'static,
) -> FileRead {
    // A read that did not run or did not end tells nothing of the file (BC-2840).
    wait_for(places, wait, read).unwrap_or_else(|w| FileRead::NotRead(w.into()))
}

/// Why [`wait_for`] gave no result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Waited {
    /// The read did not end within the wait (its thread is left to end on its own).
    TimedOut,
    /// Every place of this kind of read is held by an earlier read still waiting: this one did not run.
    Busy,
    /// No worker thread could run it, or it ended without a result (it panicked).
    Thread(String),
}

/// One read counted in its [`Places`]: the count comes down when the guard drops, when the read returns and before
/// its result is sent (BC-2841), on a panic of the read (BC-2700), or with the worker's closure when the thread
/// cannot be started.
struct Waiting(&'static Places);

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.waiting.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Runs `read` on a worker thread and waits at most `wait` for its result. A read still blocked then is left to end
/// on its own: its thread holds only what the read holds (a file or battery handle). At most `places`' limit of
/// reads of one kind wait at once; further reads of that kind are skipped meanwhile (`Busy`), and the other kinds
/// keep their own places (BC-2701).
pub fn wait_for<T: Send + 'static>(
    places: &'static Places,
    wait: Duration,
    read: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Waited> {
    wait_for_then(places, wait, read, || {})
}

/// [`wait_for`] with `after` run on the worker once it has delivered the result (tests: a worker thread that is
/// slow to end, as under load).
pub(crate) fn wait_for_then<T: Send + 'static>(
    places: &'static Places,
    wait: Duration,
    read: impl FnOnce() -> T + Send + 'static,
    after: impl FnOnce() + Send + 'static,
) -> Result<T, Waited> {
    if places.waiting.fetch_add(1, Ordering::SeqCst) >= places.max {
        places.waiting.fetch_sub(1, Ordering::SeqCst);
        return Err(Waited::Busy);
    }
    let waiting = Waiting(places);
    let (tx, rx) = mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new()
        .name("perfy-inventory-read".to_owned())
        .spawn(move || {
            // A panic in `read` unwinds through `waiting` and frees the place (BC-2700); otherwise the place is
            // freed before the result is sent, so that a read made once this one has its result finds the place
            // free even while this thread has not ended (BC-2841).
            let result = read();
            drop(waiting);
            let _ = tx.send(result);
            after();
        });
    if let Err(e) = spawned {
        return Err(Waited::Thread(e.to_string()));
    }
    rx.recv_timeout(wait).map_err(|e| match e {
        RecvTimeoutError::Timeout => Waited::TimedOut,
        RecvTimeoutError::Disconnected => {
            Waited::Thread("the read ended without a result".to_owned())
        }
    })
}

/// Reads the file `path` (a plain local drive path) through `fsobj::open_file`, without following a reparse point
/// and refusing a second link or another final path, within [`FILE_WAIT`] and in a place of `places` (the read's
/// source); more than `max` bytes is `TooLarge`.
pub fn read_file_no_follow(places: &'static Places, path: &str, max: usize) -> FileRead {
    let path = path.to_owned();
    read_with_wait(
        places,
        FILE_WAIT,
        move || match perfy_win::fsobj::open_file(&path) {
            Ok(None) => FileRead::Absent,
            Ok(Some(mut file)) => match file.read_limited(max) {
                Ok(Some(bytes)) => FileRead::Bytes(bytes),
                Ok(None) => FileRead::TooLarge,
                Err(e) => FileRead::Refused(e.to_string()),
            },
            Err(perfy_win::vendor::Refusal::NotAFile) => FileRead::NotAFile,
            Err(perfy_win::vendor::Refusal::InvalidPath(why)) => {
                FileRead::NotRead(NotRead::InvalidPath(why))
            }
            Err(perfy_win::vendor::Refusal::Os(e))
                if e.api() == "CreateFileW"
                    && !e
                        .code()
                        .is_some_and(|(_, c)| OPEN_ERRORS_OF_A_FILE_THERE.contains(&c)) =>
            {
                FileRead::NotRead(NotRead::Open(e.to_string()))
            }
            Err(e) => FileRead::Refused(e.to_string()),
        },
    )
}

// --- .wslconfig -------------------------------------------------------------------------------------------

/// The `wsl.config` value of a service without a user profile (item 222: the agent's report replaces it).
pub const NO_USER_PROFILE: &str = "no user profile";

/// The `.wslconfig` fact for a user profile folder (`None`: no profile, or a service profile under the
/// Windows folder, which has no WSL configuration): `sha256:<hex>`, `absent`, `too large`, `unreadable` (something
/// is there but was not read) or `not checked` (the read did not happen, BC-2840); a profile on a network share or
/// drive (roaming or redirected profiles) is never opened (BC-74) and gives `network path: not checked`.
pub fn wslconfig_value(profile: Option<&str>) -> String {
    wslconfig_value_with(profile, netpath::check)
}

/// [`wslconfig_value`] with the local-path check as a parameter (tests).
pub fn wslconfig_value_with(
    profile: Option<&str>,
    local: impl Fn(&str) -> Result<(), NotLocal>,
) -> String {
    let Some(profile) = profile else {
        return NO_USER_PROFILE.to_owned();
    };
    if let Err(n) = local(profile) {
        return n.text().to_owned();
    }
    if is_windows_folder(profile) {
        return NO_USER_PROFILE.to_owned();
    }
    let path = std::path::Path::new(profile).join(".wslconfig");
    // The user owns the file: no reparse point or second link is followed, and an oplock cannot hold the
    // snapshot (R14-F01).
    match read_file_no_follow(&WSLCONFIG_READS, &path.to_string_lossy(), MAX_WSLCONFIG) {
        FileRead::Absent => "absent".to_owned(),
        FileRead::TooLarge => "too large".to_owned(),
        FileRead::Bytes(bytes) => format!(
            "sha256:{}",
            sha256::hex(&sha256::sha256(&bytes)).to_ascii_lowercase()
        ),
        FileRead::NotAFile | FileRead::Refused(_) => "unreadable".to_owned(),
        // BC-2840: a read that did not happen does not say that a file is there.
        FileRead::NotRead(_) => "not checked".to_owned(),
    }
}

/// Whether `path` lies under the Windows folder (service and system profiles).
fn is_windows_folder(path: &str) -> bool {
    // The Windows folder from the OS, not the SystemRoot variable of the environment (BC-74).
    let root = perfy_win::oscheck::system_root().unwrap_or_else(|_| r"C:\Windows".to_owned());
    let p = path.to_ascii_lowercase();
    let r = root.to_ascii_lowercase();
    p == r || p.starts_with(&format!("{r}\\"))
}

// --- PATH hygiene -----------------------------------------------------------------------------------------

/// The write access of non-administrators to one PATH directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathAcl {
    /// Owner and every write entry are SYSTEM, Administrators or TrustedInstaller.
    AdminOnly,
    /// A non-administrator trustee holds a write right, or owns the folder (and can rewrite its DACL).
    Writable(String),
    /// The owner is trusted and the only non-administrator writers are service SIDs (`NT SERVICE\<name>`,
    /// `S-1-5-80-…`): no user account can plant files, only that service's code could. Reported, not a D8
    /// problem.
    ServiceOnly(String),
    /// The directory does not exist: whoever may create it can plant files in the PATH. The check of its
    /// nearest existing parent says who may (advice D8, DEC-85).
    Missing(ParentCheck),
    /// The folder could not be opened or its descriptor read.
    Unreadable(String),
    /// A network, device or relative path: never opened (BC-74).
    NotLocal(NotLocal),
}

impl PathAcl {
    pub fn text(&self) -> String {
        match self {
            PathAcl::AdminOnly => "admin-only".to_owned(),
            PathAcl::Writable(why) => format!("writable by non-admins: {why}"),
            PathAcl::ServiceOnly(who) => format!("writable by service accounts only: {who}"),
            PathAcl::Missing(_) => "missing".to_owned(),
            PathAcl::Unreadable(why) => format!("unreadable: {why}"),
            PathAcl::NotLocal(n) => n.text().to_owned(),
        }
    }
}

/// The nearest existing parent folder of a missing PATH folder and who may create a subfolder in it. With
/// nested missing folders only this parent matters: whoever creates the first missing folder owns it and
/// can create the rest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentCheck {
    /// The nearest existing parent, as written in the PATH entry; `None` when no ancestor exists (a drive or
    /// share that is not present, or a relative entry).
    pub parent: Option<String>,
    pub acl: ParentAcl,
}

/// Who may create a subfolder in the nearest existing parent (`secdesc::subfolders_only_by_admins`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParentAcl {
    /// Owner and every entry with a create-folder right are SYSTEM, Administrators or TrustedInstaller.
    AdminOnly,
    /// A non-administrator trustee may create a subfolder (or owns the parent): a D8 Warning.
    Creatable(String),
    /// Only service SIDs besides administrators may: information, as for writable folders.
    ServiceOnly(String),
    /// The parent could not be opened or its descriptor read: not checked.
    Unreadable(String),
    /// No ancestor of the entry exists: not checked.
    NoParent,
}

impl ParentAcl {
    pub fn text(&self) -> String {
        match self {
            ParentAcl::AdminOnly => "admin-only".to_owned(),
            ParentAcl::Creatable(why) => format!("creatable by non-admins: {why}"),
            ParentAcl::ServiceOnly(who) => format!("creatable by service accounts only: {who}"),
            ParentAcl::Unreadable(why) => format!("unreadable: {why}"),
            ParentAcl::NoParent => "no existing parent folder".to_owned(),
        }
    }
}

/// A SID as text for the inventory: well-known names for the usual trustees, a placeholder for the SIDs of
/// local, domain and Microsoft Entra ID accounts (identifiers), the SID itself otherwise. Item 447 (BC-3258): an
/// Entra ID account's SID (`S-1-12-1-`, a reader Perfy supports) was written as such into the PATH facts and
/// shown in D8's steps; it takes the placeholder of the other accounts, whose wording the analyzer matches.
pub fn trustee(sid: &str) -> String {
    match sid {
        "S-1-1-0" => "Everyone".to_owned(),
        "S-1-5-11" => "Authenticated Users".to_owned(),
        "S-1-5-32-545" => "Users".to_owned(),
        "S-1-5-32-546" => "Guests".to_owned(),
        "S-1-5-4" => "Interactive".to_owned(),
        "S-1-3-0" => "Creator Owner".to_owned(),
        "S-1-15-2-1" => "All Application Packages".to_owned(),
        s if s.starts_with("S-1-5-21-") || s.starts_with("S-1-12-1-") => {
            "a local or domain account".to_owned()
        }
        s if names_no_one(s) => s.to_owned(),
        _ => OTHER_ACCOUNT.to_owned(),
    }
}

/// The trustee text of a SID that may identify someone or something and has no name above.
pub const OTHER_ACCOUNT: &str = "an account Perfy does not name";

/// Whether a SID names no one and is kept as it is (security review of item 447, F2: the rule listed the
/// personal SIDs and kept every other, so a virtual machine's `S-1-5-83-1-<GUID>`, a logon session's
/// `S-1-5-5-X-Y` or a Microsoft account's `S-1-11-96-...` was stored): built-in groups (`S-1-5-32-`), service
/// SIDs (`S-1-5-80-`, a hash of a service's name), app package and capability SIDs (`S-1-15-`), integrity
/// labels (`S-1-16-`), the world, local and creator authorities (`S-1-1-`, `S-1-2-`, `S-1-3-`) and the
/// well-known NT accounts of one sub-authority (`S-1-5-18`, `S-1-5-19`).
fn names_no_one(sid: &str) -> bool {
    [
        "S-1-5-32-",
        "S-1-5-80-",
        "S-1-15-",
        "S-1-16-",
        "S-1-1-",
        "S-1-2-",
        "S-1-3-",
    ]
    .iter()
    .any(|p| sid.starts_with(p))
        || sid
            .strip_prefix("S-1-5-")
            .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
}

/// The verdict of the admin-only policy on a parsed descriptor.
pub fn acl_of(problem: Result<(), secdesc::AclProblem>) -> PathAcl {
    match problem {
        Ok(()) => PathAcl::AdminOnly,
        Err(secdesc::AclProblem::WritableBy { sid, mask }) => {
            PathAcl::Writable(format!("{} (0x{mask:08X})", trustee(&sid)))
        }
        Err(secdesc::AclProblem::OwnerNotTrusted(Some(sid))) => {
            PathAcl::Writable(format!("owner {}", trustee(&sid)))
        }
        Err(secdesc::AclProblem::OwnerNotTrusted(None)) => PathAcl::Writable("no owner".to_owned()),
        Err(secdesc::AclProblem::NullDacl) => PathAcl::Writable("NULL DACL".to_owned()),
        Err(other) => PathAcl::Unreadable(other.to_string()),
    }
}

/// The descriptor of a folder; `Ok(None)` when the folder does not exist (not found, invalid name, bad
/// path), `Err` with the reason when it exists but cannot be read.
fn folder_descriptor(dir: &str) -> Result<Option<secdesc::Descriptor>, String> {
    let folder = match vendor::open_folder(dir) {
        Ok(f) => f,
        Err(vendor::Refusal::Os(e))
            if matches!(
                e.code(),
                Some((perfy_win::CodeKind::Win32, 2 | 3 | 123 | 161))
            ) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e.to_string()),
    };
    let bytes = secdesc::read(folder.as_handle()).map_err(|e| e.to_string())?;
    secdesc::parse(&bytes)
        .map(Some)
        .ok_or_else(|| "malformed security descriptor".to_owned())
}

fn check_dir(dir: &str) -> PathAcl {
    check_dir_with(dir, netpath::check, folder_descriptor)
}

/// The verdict on one PATH entry. `local` runs first and alone on a network, device or relative entry
/// (BC-74): `descriptor` (the only file-system access) is never called for it, nor for its parents.
pub fn check_dir_with(
    dir: &str,
    local: impl Fn(&str) -> Result<(), NotLocal>,
    descriptor: impl Fn(&str) -> Result<Option<secdesc::Descriptor>, String>,
) -> PathAcl {
    if let Err(n) = local(dir) {
        return PathAcl::NotLocal(n);
    }
    let d = match descriptor(dir) {
        Ok(Some(d)) => d,
        Ok(None) => return PathAcl::Missing(check_parent(dir, descriptor)),
        Err(why) => return PathAcl::Unreadable(why),
    };
    // A root that is itself a PATH entry: a file planted in it is found by name, so add-file counts there too
    // (DEC-188 review); creating a subfolder still does not.
    let place = if dir.trim_end_matches('\\').len() == 2 {
        secdesc::FolderPlace::SearchRoot
    } else {
        secdesc::FolderPlace::Plain
    };
    match secdesc::admin_only_at(&d, place) {
        Err(secdesc::AclProblem::WritableBy { .. }) => {
            match service_holders(&d, secdesc::WRITE_RIGHTS) {
                Some(services) => PathAcl::ServiceOnly(services.join(", ")),
                None => acl_of(secdesc::admin_only_at(&d, place)),
            }
        }
        other => acl_of(other),
    }
}

/// The verdict of the create-subfolder policy on a parent's descriptor.
pub fn parent_acl_of(d: &secdesc::Descriptor) -> ParentAcl {
    match secdesc::subfolders_only_by_admins(d) {
        Ok(()) => ParentAcl::AdminOnly,
        Err(secdesc::AclProblem::WritableBy { sid, mask }) => {
            match service_holders(d, secdesc::CREATE_FOLDER_RIGHTS) {
                Some(services) => ParentAcl::ServiceOnly(services.join(", ")),
                None => ParentAcl::Creatable(format!("{} (0x{mask:08X})", trustee(&sid))),
            }
        }
        Err(secdesc::AclProblem::OwnerNotTrusted(Some(sid))) => {
            ParentAcl::Creatable(format!("owner {}", trustee(&sid)))
        }
        Err(secdesc::AclProblem::OwnerNotTrusted(None)) => {
            ParentAcl::Creatable("no owner".to_owned())
        }
        Err(secdesc::AclProblem::NullDacl) => ParentAcl::Creatable("NULL DACL".to_owned()),
        Err(other) => ParentAcl::Unreadable(other.to_string()),
    }
}

/// The ancestors of a PATH entry, nearest first (`C:\A\B` gives `C:\A`, then `C:\`); a relative entry or a
/// bare root has none.
pub fn ancestors(dir: &str) -> Vec<String> {
    let path = std::path::Path::new(dir);
    if !path.is_absolute() {
        return Vec::new();
    }
    path.ancestors()
        .skip(1)
        .filter_map(|p| p.to_str())
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Walks up from a missing folder to its nearest existing parent (`descriptor` as [`folder_descriptor`]: the
/// OS read, or a fixed table in tests) and judges who may create a subfolder there. Reads only.
pub fn check_parent(
    dir: &str,
    descriptor: impl Fn(&str) -> Result<Option<secdesc::Descriptor>, String>,
) -> ParentCheck {
    for parent in ancestors(dir) {
        let acl = match descriptor(&parent) {
            Ok(None) => continue,
            Ok(Some(d)) => parent_acl_of(&d),
            Err(why) => ParentAcl::Unreadable(why),
        };
        return ParentCheck {
            parent: Some(parent),
            acl,
        };
    }
    ParentCheck {
        parent: None,
        acl: ParentAcl::NoParent,
    }
}

/// `ACCESS_ALLOWED_ACE_TYPE` and the deny entry types (winnt.h); `INHERIT_ONLY_ACE`.
const ACCESS_ALLOWED: u8 = 0;
const ACCESS_DENIED_TYPES: [u8; 4] = [1, 6, 10, 12];
const INHERIT_ONLY: u8 = 0x08;

/// The service SIDs holding write rights (see [`service_holders`]).
pub fn service_writers(d: &secdesc::Descriptor) -> Option<Vec<String>> {
    service_holders(d, secdesc::WRITE_RIGHTS)
}

/// The service SIDs holding a bit of `rights` when the owner is trusted and every other holder is SYSTEM,
/// Administrators or TrustedInstaller; `None` when a non-service, non-administrator trustee holds one, when
/// no service does, or on an entry type this pass does not know (the folder then stays `Writable`, or
/// `Creatable` for a parent). Informational only: the policies of `secdesc` are unchanged.
pub fn service_holders(d: &secdesc::Descriptor, rights: u32) -> Option<Vec<String>> {
    if !d
        .owner
        .as_deref()
        .is_some_and(|o| secdesc::TRUSTED.contains(&o))
    {
        return None;
    }
    let mut services = Vec::new();
    for ace in d.dacl.as_ref()? {
        if ACCESS_DENIED_TYPES.contains(&ace.kind) || ace.flags & INHERIT_ONLY != 0 {
            continue;
        }
        if ace.kind != ACCESS_ALLOWED {
            return None;
        }
        let sid = ace.sid.as_deref()?;
        if secdesc::TRUSTED.contains(&sid) || ace.mask & rights == 0 {
            continue;
        }
        if !sid.starts_with("S-1-5-80-") {
            return None;
        }
        if !services.iter().any(|s| s == sid) {
            services.push(sid.to_owned());
        }
    }
    (!services.is_empty()).then_some(services)
}

/// A PATH entry with the user name of a profile folder replaced: `C:\Users\name\x` gives `C:\Users\<user>\x`.
pub fn redact_profile(dir: &str) -> String {
    let lower = dir.to_ascii_lowercase();
    let Some(at) = lower.find(r":\users\") else {
        return dir.to_owned();
    };
    let start = at.saturating_add(r":\users\".len());
    let Some(rest) = dir.get(start..) else {
        return dir.to_owned();
    };
    let tail = rest
        .find('\\')
        .and_then(|i| rest.get(i..))
        .unwrap_or_default();
    let name = rest
        .get(..rest.len().saturating_sub(tail.len()))
        .unwrap_or_default();
    if name.is_empty()
        || name.eq_ignore_ascii_case("public")
        || name.eq_ignore_ascii_case("default")
    {
        return dir.to_owned();
    }
    format!("{}<user>{tail}", dir.get(..start).unwrap_or_default())
}

/// The PATH items from each entry and its verdict, plus the count of entries writable by non-admins (D8).
/// A missing entry also gets `path.<nnn>.parent` (its nearest existing parent, when one exists) and
/// `path.<nnn>.parent_acl` (who may create a subfolder there).
pub fn path_items(facts: &mut Facts, entries: &[(String, PathAcl)]) {
    let mut writable = 0usize;
    let mut service_only = 0usize;
    let mut missing = 0usize;
    for (i, (dir, acl)) in entries.iter().enumerate() {
        facts.put(&format!("path.{i:03}.dir"), &redact_profile(dir));
        facts.put(&format!("path.{i:03}.acl"), &acl.text());
        match acl {
            PathAcl::Writable(_) => writable = writable.saturating_add(1),
            PathAcl::ServiceOnly(_) => service_only = service_only.saturating_add(1),
            PathAcl::Missing(check) => {
                missing = missing.saturating_add(1);
                if let Some(parent) = &check.parent {
                    facts.put(&format!("path.{i:03}.parent"), &redact_profile(parent));
                }
                facts.put(&format!("path.{i:03}.parent_acl"), &check.acl.text());
            }
            _ => {}
        }
    }
    facts.put("path.entries", &entries.len().to_string());
    facts.put("path.writable", &writable.to_string());
    facts.put("path.service_writable", &service_only.to_string());
    facts.put("path.missing", &missing.to_string());
}

/// The machine PATH split into directories (empty entries dropped, surrounding quotes removed).
pub fn split_path(path: &str) -> Vec<String> {
    path.split(';')
        .map(|e| e.trim().trim_matches('"').trim().to_owned())
        .filter(|e| !e.is_empty())
        .collect()
}

fn path_hygiene(facts: &mut Facts) {
    match reg::hklm_strings(ENVIRONMENT_KEY, "Path") {
        Ok(value) => {
            let joined = value.unwrap_or_default().join(";");
            let entries: Vec<(String, PathAcl)> = split_path(&joined)
                .into_iter()
                .map(|dir| {
                    let acl = check_dir(&dir);
                    (dir, acl)
                })
                .collect();
            path_items(facts, &entries);
        }
        Err(e) => facts.put("path.error", &e.to_string()),
    }
}

/// One snapshot of every source (none needs a privilege; see the module documentation).
pub fn snapshot(taken_at: Timestamp) -> Snapshot {
    let mut facts = Facts::default();
    // First: a snapshot taken again at the end of a settle time of the D3DKMT calls reads the GPU part before the
    // temperature provider's next read can start another one (GPU_RETRY_MARGIN).
    gpus(&mut facts);
    displays(&mut facts);
    nets(&mut facts);
    devices::platform(&mut facts);
    devices::usb(&mut facts);
    disks(&mut facts);
    pagefile(&mut facts);
    facts.put(
        "wsl.config",
        &wslconfig_value(std::env::var("USERPROFILE").ok().as_deref()),
    );
    path_hygiene(&mut facts);
    platform::smbios(&mut facts);
    platform::os_version(&mut facts);
    oemtool::oem_tools(&mut facts);
    platform::microcode(&mut facts);
    platform::cpu_topology(&mut facts);
    platform::emi(&mut facts);
    platform::power_plan(&mut facts);
    battery::batteries(&mut facts);
    battery::power_capabilities(&mut facts);
    platform::x3d(&mut facts);
    platform::vbs(&mut facts);
    platform::agent_facts(&mut facts);
    facts.into_snapshot(taken_at)
}

/// LC-06: the facts a user fixes in Windows and expects the Advice page to clear on Refresh, read again (the power
/// plan, the V-Cache service and driver, the pagefile and the machine PATH: no privilege, a few milliseconds each)
/// and put into `previous`, which keeps every other fact. The families are [`inventory::READ_FAMILIES`]; the
/// agent's facts are merged by the caller. N3L-F07: not `.wslconfig`, which [`snapshot`] reads from `USERPROFILE`:
/// the service's account has no user profile (`no user profile`), so reading it again could not show a fix; it
/// stays as the snapshot read it.
pub fn refresh_volatile(previous: &Snapshot, taken_at: Timestamp) -> Snapshot {
    let mut facts = Facts::default();
    pagefile(&mut facts);
    path_hygiene(&mut facts);
    platform::power_plan(&mut facts);
    platform::x3d(&mut facts);
    previous.with_families_replaced(&inventory::READ_FAMILIES, facts.items(), taken_at)
}

// --- Thread -----------------------------------------------------------------------------------------------

/// What asked for a snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cause {
    /// An OS event: resume or device change.
    Event,
    /// A change of the console session agent's facts (Game Mode, BitLocker, ...).
    Facts,
}

enum Message {
    Trigger(Cause),
    Stop,
}

/// Which triggers wait in the thread's queue, unread: one flag per cause (BC-2944). The thread takes no message
/// while it reads a snapshot, and a read of a slow or stuck device has no bound, so a trigger is queued only
/// when none of its cause waits already: the queue holds at most one trigger per cause, however many device
/// notifications and fact changes arrive meanwhile. Nothing is lost by that: the thread dates a trigger by the
/// time it reads it, so several read together count as one.
#[derive(Debug, Default)]
struct Queued {
    event: AtomicBool,
    facts: AtomicBool,
}

impl Queued {
    fn of(&self, cause: Cause) -> &AtomicBool {
        match cause {
            Cause::Event => &self.event,
            Cause::Facts => &self.facts,
        }
    }
}

/// Requests an inventory snapshot (resume, device change, agent facts); cloneable and usable from any thread.
#[derive(Clone)]
pub struct InventoryTrigger {
    sender: mpsc::Sender<Message>,
    queued: Arc<Queued>,
}

impl InventoryTrigger {
    /// Requests a snapshot after an OS event (resume, device change).
    pub fn request(&self) {
        self.send(Cause::Event);
    }

    /// Requests a snapshot after a change of the console session agent's facts: at most one such snapshot per
    /// [`Pacing::facts_interval`] (SG3AR-F02); a change within it goes into the next allowed snapshot.
    pub fn facts_changed(&self) {
        self.send(Cause::Facts);
    }

    fn send(&self, cause: Cause) {
        // Already queued and unread: the thread will date it no earlier than now.
        if self.queued.of(cause).swap(true, Ordering::SeqCst) {
            return;
        }
        let _ = self.sender.send(Message::Trigger(cause));
    }
}

/// The inventory thread; dropping it stops the thread after the snapshot in progress.
pub struct InventoryTask {
    sender: mpsc::Sender<Message>,
    queued: Arc<Queued>,
    thread: Option<JoinHandle<()>>,
}

impl InventoryTask {
    pub fn trigger(&self) -> InventoryTrigger {
        InventoryTrigger {
            sender: self.sender.clone(),
            queued: Arc::clone(&self.queued),
        }
    }
}

/// How long dropping an [`InventoryTask`] waits for a snapshot in progress (reads of slow devices).
pub const STOP_WAIT: Duration = Duration::from_secs(5);

impl Drop for InventoryTask {
    /// Stops the thread and waits at most [`STOP_WAIT`] for it: a snapshot stuck in a read does not hold the
    /// collector's stop (AGENTS.md §15); the thread is then left to end with the process.
    fn drop(&mut self) {
        let _ = self.sender.send(Message::Stop);
        if let Some(t) = self.thread.take() {
            let end = std::time::Instant::now().checked_add(STOP_WAIT);
            while !t.is_finished() && end.is_some_and(|e| std::time::Instant::now() < e) {
                std::thread::sleep(Duration::from_millis(10));
            }
            if t.is_finished() {
                let _ = t.join();
            }
        }
    }
}

/// A burst of triggers: its first and last trigger, and whether agent facts are in it.
#[derive(Clone, Copy, Debug)]
struct Burst {
    first: Duration,
    last: Duration,
    facts: bool,
}

/// When the inventory thread takes its snapshots, on a monotonic time line (time since the thread started):
/// every `period` after the last snapshot; `settle` after the last trigger of a burst but at most `max_settle`
/// after its first; and a burst with agent facts in it only `facts_interval` after the last snapshot that agent
/// facts triggered (SG3AR-F02). Facts that change before that are pending: they are due at the end of the
/// interval, and any snapshot taken before (periodic, resume, device change) includes them.
#[derive(Debug)]
struct Schedule {
    pacing: Pacing,
    next_periodic: Duration,
    burst: Option<Burst>,
    facts_pending: bool,
    last_facts: Option<Duration>,
    /// The last snapshot's GPU part was not read (a settle time of the D3DKMT calls, item 261): the next
    /// snapshot is due then at the latest.
    retry: Option<Duration>,
}

impl Schedule {
    /// The schedule after the start snapshot, taken at `now`.
    fn new(pacing: Pacing, now: Duration) -> Schedule {
        Schedule {
            pacing,
            next_periodic: now.saturating_add(pacing.period),
            burst: None,
            facts_pending: false,
            last_facts: None,
            retry: None,
        }
    }

    /// The GPU part is to be read again: another snapshot is due at `at` at the latest (`None`: no retry).
    fn retry_at(&mut self, at: Option<Duration>) {
        self.retry = at;
    }

    /// When the next snapshot that agent facts trigger is allowed.
    fn facts_allowed_at(&self) -> Duration {
        self.last_facts.map_or(Duration::ZERO, |t| {
            t.saturating_add(self.pacing.facts_interval)
        })
    }

    fn trigger(&mut self, now: Duration, cause: Cause) {
        let facts = cause == Cause::Facts;
        if facts && now < self.facts_allowed_at() {
            self.facts_pending = true;
            return;
        }
        let burst = self.burst.get_or_insert(Burst {
            first: now,
            last: now,
            facts: false,
        });
        burst.last = now;
        burst.facts |= facts;
    }

    /// When the next snapshot is due, the retry of the GPU part left out.
    fn scheduled(&self) -> Duration {
        let mut at = self.next_periodic;
        if let Some(b) = &self.burst {
            let settled = b.last.saturating_add(self.pacing.settle);
            at = at.min(settled.min(b.first.saturating_add(self.pacing.max_settle)));
        }
        if self.facts_pending {
            at = at.min(self.facts_allowed_at());
        }
        at
    }

    /// When the next snapshot is due.
    fn deadline(&self) -> Duration {
        let at = self.scheduled();
        self.retry.map_or(at, |retry| at.min(retry))
    }

    /// Records the snapshot taken at `now`: whatever was due, it includes the latest facts.
    fn taken(&mut self, now: Duration) {
        let facts_due = self.facts_pending && now >= self.facts_allowed_at();
        if facts_due || self.burst.is_some_and(|b| b.facts) {
            self.last_facts = Some(now);
        }
        self.next_periodic = now.saturating_add(self.pacing.period);
        self.burst = None;
        self.facts_pending = false;
        self.retry = None;
    }
}

/// The time line and the trigger channel of the inventory thread (tests replace both with a simulated day).
trait Waiter {
    /// The time since the thread started.
    fn now(&self) -> Duration;
    /// The next message, or `None` after `timeout` without one.
    fn wait(&mut self, timeout: Duration) -> Option<Message>;
}

struct ChannelWaiter {
    receiver: mpsc::Receiver<Message>,
    queued: Arc<Queued>,
    start: std::time::Instant,
}

impl Waiter for ChannelWaiter {
    fn now(&self) -> Duration {
        self.start.elapsed()
    }

    fn wait(&mut self, timeout: Duration) -> Option<Message> {
        match self.receiver.recv_timeout(timeout) {
            Ok(Message::Trigger(cause)) => {
                // Read: a trigger of this cause that comes from now on is queued again.
                self.queued.of(cause).store(false, Ordering::SeqCst);
                Some(Message::Trigger(cause))
            }
            Ok(Message::Stop) => Some(Message::Stop),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Message::Stop),
        }
    }
}

/// An episode of snapshots whose GPU part was not read, or that listed fewer GPUs than the GPU part read last
/// ([`GpuKeep`]).
#[derive(Clone, Copy, Debug)]
struct Episode {
    /// When its first snapshot was taken.
    since: Duration,
    /// The retries taken so far.
    retries: u32,
    /// When its last snapshot or retry was taken: an episode of fewer GPUs listed is retried
    /// [`GPU_FEWER_DELAY`] after it.
    tried: Duration,
}

impl Episode {
    fn new(now: Duration) -> Episode {
        Episode {
            since: now,
            retries: 0,
            tried: now,
        }
    }

    /// Whether this episode of fewer GPUs listed has reached its bound at `now` ([`GPU_FEWER_RETRIES`],
    /// [`GPU_FEWER_WINDOW`]).
    fn fewer_over(&self, now: Duration) -> bool {
        self.retries >= GPU_FEWER_RETRIES || now >= self.since.saturating_add(GPU_FEWER_WINDOW)
    }
}

/// The `gpu` facts of `snapshot` (`gpu.count`, `gpu.error`, `gpu.N.*`).
fn gpu_family_items(snapshot: &Snapshot) -> Vec<Item> {
    snapshot
        .items()
        .iter()
        .filter(|i| inventory::in_any_family(&i.key, &GPU_FAMILY))
        .cloned()
        .collect()
}

/// The GPU part on the inventory thread (item 261, BC-784): a snapshot whose GPU part could not be read (a settle
/// time of the D3DKMT calls, or an enumeration that failed) must not reach the store as "every GPU fact removed",
/// which it would record as one change event per key, and again as added when the part is read.
///
/// - Such a snapshot carries the GPU part read last, unchanged; its other facts are its own.
/// - With no GPU part read yet since the thread started, it is held back, not sunk; a later snapshot that reads
///   the GPU part replaces it. At the bound ([`GPU_RETRIES`], [`GPU_RETRY_WINDOW`]) it is sunk as it is, with
///   `gpu.error`, as a failed enumeration was before the settle gate. A stop drops it: the store keeps the
///   inventory it holds, and the next start reads the facts again.
/// - The snapshot is taken again at the end of the settle time, a bounded number of times ([`Episode`]).
/// - Once an episode has ended without the GPU part read, the snapshots that carry the kept facts also carry
///   `gpu.error` starting with [`GPU_STALE`] (the time of the last read, and why the part was not read since),
///   until a snapshot reads the GPU part: an enumeration that keeps failing (a broken driver) is recorded, once,
///   with a text that stays the same from one snapshot to the next.
/// - A snapshot whose enumeration succeeded is sunk as it is (a GPU added is a change), unless it lists fewer GPUs
///   than the GPU part read last (item 471, BC-3261: an adapter leaves the list while its driver is replaced). It
///   then carries that part, without `gpu.error`, and is taken again [`GPU_FEWER_DELAY`] later; the episode ends
///   at the first snapshot that lists as many GPUs or more, sunk as it is (nothing recorded when its GPU part is
///   the one carried), or at the bound ([`GPU_FEWER_RETRIES`], [`GPU_FEWER_WINDOW`]), after which the first
///   snapshot that lists fewer GPUs is sunk as it is: a GPU removed is a change, recorded that much later. A
///   failed read during this episode is handled as above and neither ends it nor restarts its bound; a snapshot
///   that lists fewer GPUs ends an episode of failed reads. When the bound passes with the reads since failed or
///   not made (review R471-F4: an external GPU unplugged, then the D3DKMT calls fail), the listing the episode
///   saw last becomes the GPU part read last: the snapshots carry it, so the removal is recorded, and a
///   [`GPU_STALE`] marker names its time.
/// - The kept part lives on this thread only: after a collector start the first snapshot has none, so an
///   enumeration that lists no GPU then (a driver being replaced at the start) is recorded as it is.
#[derive(Debug, Default)]
struct GpuKeep {
    /// The `gpu` facts of the last snapshot whose GPU part was read and sunk as it is (or the listing an episode
    /// of fewer GPUs listed saw last, once its bound passed), and when it was taken.
    last: Option<(Timestamp, Vec<Item>)>,
    /// The snapshot held back.
    held: Option<Snapshot>,
    /// The episode of failed reads in progress.
    episode: Option<Episode>,
    /// The episode of fewer GPUs listed than in `last` in progress: it lasts until a snapshot whose GPU part was
    /// read is sunk as it is, or until its bound passes with no such snapshot ([`GpuKeep::adopt_fewer`]).
    fewer: Option<Episode>,
    /// The `gpu` facts of the last snapshot of the episode of fewer GPUs listed that listed fewer GPUs, and when
    /// it was taken.
    seen: Option<(Timestamp, Vec<Item>)>,
    /// Why the GPU part of the episode in progress was not read: the error of its last failed enumeration.
    reason: Option<String>,
    /// The `gpu.error` item carried with the kept facts since an episode ended without the GPU part read.
    stale: Option<Item>,
}

impl GpuKeep {
    /// The episode in progress ends without the GPU part read: from now on the kept facts carry `gpu.error`
    /// ([`GPU_STALE`]), unless they already do. Its text holds no value that changes from one snapshot to the
    /// next (the time of the last read, and the reason of the first episode that ended), so the store records it
    /// once.
    fn end_episode(&mut self) {
        self.episode = None;
        if self.stale.is_none() {
            self.stale = self.stale_item();
        }
    }

    /// The [`GPU_STALE`] item for the GPU part read last (`None` without one).
    fn stale_item(&self) -> Option<Item> {
        let (at, _) = self.last.as_ref()?;
        let at = perfy_model::log::utc_millis(*at);
        let reason = self.reason.as_deref().unwrap_or(GPU_SETTLING);
        Item::new(
            "gpu.error",
            &format!("{GPU_STALE} {at}: {reason}; {GPU_KEPT}"),
        )
        .or_else(|_| Item::new("gpu.error", &format!("{GPU_STALE} {at}; {GPU_KEPT}")))
        .ok()
    }

    /// At `now`, past the bound of the episode of fewer GPUs listed with no snapshot whose GPU part was read sunk
    /// since (the reads failed or were not made: R471-F4), the listing it saw last becomes the GPU part read last,
    /// so the snapshots carry it and the removal is recorded; a [`GPU_STALE`] marker already carried names its
    /// time from then on.
    fn adopt_fewer(&mut self, now: Duration) {
        if !self.fewer.is_some_and(|f| f.fewer_over(now)) {
            return;
        }
        self.fewer = None;
        if let Some(seen) = self.seen.take() {
            self.last = Some(seen);
            if self.stale.is_some() {
                self.stale = self.stale_item();
            }
        }
    }

    /// A retry of the episodes in progress is taken at `now` (counted before the snapshot, so one that panics
    /// counts too).
    fn retried(&mut self, now: Duration) {
        for episode in [&mut self.episode, &mut self.fewer].into_iter().flatten() {
            episode.retries = episode.retries.saturating_add(1);
            episode.tried = now;
        }
    }

    /// `snapshot`, whose GPU part was read, taken at `now`, with the GPU part read last in its place when it lists
    /// fewer GPUs than that part within the bound of the episode of fewer GPUs listed, which it starts if none runs
    /// (it ends any episode of failed reads). `None`: it is to be sunk as it is.
    fn keep_fewer(&mut self, snapshot: &Snapshot, now: Duration) -> Option<Snapshot> {
        let count = |value: Option<&str>| value.and_then(|v| v.parse::<usize>().ok());
        let (_, part) = self.last.as_ref()?;
        let before = count(
            part.iter()
                .find(|i| i.key == "gpu.count")
                .map(|i| i.value.as_str()),
        )?;
        if count(snapshot.get("gpu.count"))? >= before {
            return None;
        }
        if self.fewer.get_or_insert(Episode::new(now)).fewer_over(now) {
            return None;
        }
        self.held = None;
        self.episode = None;
        self.reason = None;
        self.stale = None;
        let kept = snapshot.with_families_replaced(&GPU_FAMILY, part, snapshot.taken_at);
        self.seen = Some((snapshot.taken_at, gpu_family_items(snapshot)));
        Some(kept)
    }

    /// What to sink for `snapshot`, taken at `now`.
    fn pass(&mut self, snapshot: Snapshot, now: Duration) -> Option<Snapshot> {
        if let Some(fewer) = &mut self.fewer {
            fewer.tried = now;
        }
        if !gpu_not_read(&snapshot) {
            if let Some(kept) = self.keep_fewer(&snapshot, now) {
                return Some(kept);
            }
            self.fewer = None;
            self.seen = None;
            if snapshot.get("gpu.count").is_some() {
                self.last = Some((snapshot.taken_at, gpu_family_items(&snapshot)));
            }
            self.held = None;
            self.episode = None;
            self.reason = None;
            self.stale = None;
            return Some(snapshot);
        }
        if let Some(detail) = snapshot
            .get("gpu.error")
            .and_then(|e| e.strip_prefix(GPU_NOT_READ))
            .and_then(|e| e.strip_prefix(": "))
        {
            self.reason = Some(detail.to_owned());
        }
        self.adopt_fewer(now);
        self.episode.get_or_insert(Episode::new(now));
        let bound = self.retry_at(now, None).is_none();
        if bound {
            self.end_episode();
        }
        match &self.last {
            Some((_, part)) => {
                self.held = None;
                let fresh: Vec<Item> = part.iter().chain(&self.stale).cloned().collect();
                Some(snapshot.with_families_replaced(&GPU_FAMILY, &fresh, snapshot.taken_at))
            }
            None if bound => {
                self.held = None;
                Some(snapshot)
            }
            None => {
                self.held = Some(snapshot);
                None
            }
        }
    }

    /// When the snapshot is due again at `now` for the episode of failed reads, with `left` of a settle time of the
    /// D3DKMT calls running: at its end plus [`GPU_RETRY_MARGIN`], at the bound of the episode at the latest.
    /// `None`: no episode runs, or its bound is reached.
    fn retry_at(&self, now: Duration, left: Option<Duration>) -> Option<Duration> {
        let episode = self.episode?;
        let end = episode.since.saturating_add(GPU_RETRY_WINDOW);
        if episode.retries >= GPU_RETRIES || now >= end {
            return None;
        }
        Some(
            now.saturating_add(left.unwrap_or(Duration::ZERO))
                .saturating_add(GPU_RETRY_MARGIN)
                .min(end),
        )
    }

    /// When the snapshot is due again at `now` for the episode of fewer GPUs listed, with `left` of a settle time
    /// running: [`GPU_FEWER_DELAY`] after its last snapshot or retry, after the end of the settle time plus
    /// [`GPU_RETRY_MARGIN`] if later, at the bound of the episode at the latest. `None`: no such episode runs, or
    /// its bound is reached.
    fn fewer_retry_at(&self, now: Duration, left: Option<Duration>) -> Option<Duration> {
        let episode = self.fewer?;
        if episode.fewer_over(now) {
            return None;
        }
        let settled = left.map_or(now, |l| {
            now.saturating_add(l).saturating_add(GPU_RETRY_MARGIN)
        });
        Some(
            episode
                .tried
                .saturating_add(GPU_FEWER_DELAY)
                .max(settled)
                .min(episode.since.saturating_add(GPU_FEWER_WINDOW)),
        )
    }

    /// The next retry at `now` with `left` of a settle time running, the earlier of the two episodes'
    /// ([`GpuKeep::retry_at`], [`GpuKeep::fewer_retry_at`]); an episode of fewer GPUs listed past its bound is
    /// settled first ([`GpuKeep::adopt_fewer`]). When the episode of failed reads has no retry (its bound is
    /// reached), it ends and the snapshot held back, if any, is returned to be sunk as it is (a snapshot is held
    /// back only before a GPU part was read, so never during an episode of fewer GPUs listed).
    fn next(
        &mut self,
        now: Duration,
        left: Option<Duration>,
    ) -> (Option<Duration>, Option<Snapshot>) {
        self.adopt_fewer(now);
        let fewer = self.fewer_retry_at(now, left);
        if let Some(at) = self.retry_at(now, left) {
            return (Some(fewer.map_or(at, |f| f.min(at))), None);
        }
        if self.episode.is_some() {
            self.end_episode();
        }
        (fewer, self.held.take())
    }
}

/// The inventory thread's loop: a snapshot at once, then as [`Schedule`] says, until `Stop`. The GPU part goes
/// through [`GpuKeep`]; `settle_left` is the time left of the settle time of the D3DKMT calls (`None`: none
/// runs).
fn run(
    waiter: &mut impl Waiter,
    pacing: Pacing,
    clock: &dyn Clock,
    take: impl Fn(Timestamp) -> Snapshot,
    settle_left: impl Fn() -> Option<Duration>,
    mut sink: impl FnMut(Snapshot),
) {
    // AGENTS.md §15: a snapshot that panics (a device or table read on unexpected data) is skipped; the next
    // one is taken on schedule. The panic hook has logged it.
    let read =
        || std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| take(clock.now_utc()))).ok();
    let mut deliver = |snapshot: Snapshot| {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sink(snapshot)));
    };
    let mut gpu = GpuKeep::default();
    if let Some(out) = read().and_then(|snapshot| gpu.pass(snapshot, waiter.now())) {
        deliver(out);
    }
    let mut schedule = Schedule::new(pacing, waiter.now());
    let (again, held) = gpu.next(waiter.now(), settle_left());
    if let Some(held) = held {
        deliver(held);
    }
    schedule.retry_at(again);
    loop {
        let now = waiter.now();
        let deadline = schedule.deadline();
        if now >= deadline {
            // Only the retry of the GPU part is due: no snapshot while a settle time runs; wait for its end again,
            // within the episode's bound.
            let retry = schedule.scheduled() > now;
            if retry && let Some(left) = settle_left() {
                let (again, held) = gpu.next(now, Some(left));
                if let Some(held) = held {
                    deliver(held);
                }
                schedule.retry_at(again);
                continue;
            }
            if retry {
                gpu.retried(now);
            }
            if let Some(out) = read().and_then(|snapshot| gpu.pass(snapshot, waiter.now())) {
                deliver(out);
            }
            let taken = waiter.now();
            schedule.taken(taken);
            let (again, held) = gpu.next(taken, settle_left());
            if let Some(held) = held {
                deliver(held);
            }
            schedule.retry_at(again);
            continue;
        }
        match waiter.wait(deadline.saturating_sub(now)) {
            Some(Message::Trigger(cause)) => schedule.trigger(waiter.now(), cause),
            Some(Message::Stop) => return,
            None => {}
        }
    }
}

/// Starts the inventory thread: a snapshot at once, then every `period`, and `settle` after the last of a burst
/// of triggers but at most `max_settle` after its first, with at most one snapshot that agent facts triggered per
/// `facts_interval` ([`Pacing`]); each goes to `sink` (the store). `take` makes the snapshot (tests inject one).
pub fn spawn_with(
    clock: Arc<dyn Clock>,
    pacing: Pacing,
    take: impl Fn(Timestamp) -> Snapshot + Send + 'static,
    sink: impl FnMut(Snapshot) + Send + 'static,
) -> std::io::Result<InventoryTask> {
    let (sender, receiver) = mpsc::channel();
    let queued = Arc::new(Queued::default());
    let thread_queued = Arc::clone(&queued);
    let thread = std::thread::Builder::new()
        .name("perfy-inventory".to_owned())
        .spawn(move || {
            let mut waiter = ChannelWaiter {
                receiver,
                queued: thread_queued,
                start: std::time::Instant::now(),
            };
            run(
                &mut waiter,
                pacing,
                &*clock,
                take,
                || Gate::global().left(),
                sink,
            );
        })?;
    Ok(InventoryTask {
        sender,
        queued,
        thread: Some(thread),
    })
}

/// [`spawn_with`] with the real sources and [`PACING`].
pub fn spawn(
    clock: Arc<dyn Clock>,
    sink: impl FnMut(Snapshot) + Send + 'static,
) -> std::io::Result<InventoryTask> {
    spawn_with(clock, PACING, snapshot, sink)
}

#[cfg(test)]
#[path = "inventory_tests.rs"]
mod tests;
