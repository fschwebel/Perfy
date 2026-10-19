//! Inventory snapshots (docs/design/sensors.md section 12): display EDID facts, GPU BAR size and Resizable BAR
//! state, pagefile configuration, the `.wslconfig` content hash and the write access of non-administrators to
//! the machine PATH directories (advice D8), the adapter names of the GPUs and network interfaces (UIR-23, user
//! renamable network aliases escaped by `sanitize`), the drive letters of each disk's volumes and the disk that holds
//! Windows ([`disk_volume_items`]), and the platform facts of the day-0 advice ([`platform`]: SMBIOS
//! BIOS, board, processor and memory devices). [`snapshot`] reads every source once and never fails: a source
//! that cannot be read gives a `<prefix>.error` item. [`spawn`] runs it on a thread of its own at start, hourly
//! and on request (resume, device change), and hands each snapshot to the store, which keeps it only when its
//! facts changed and writes a change event per key.
//!
//! Privacy: no serial number (the EDID and SMBIOS serial fields are never read), no SID of a local or domain account, no
//! user name (user-profile folders in PATH entries are written `X:\Users\<user>\...`), and never the content
//! of `.wslconfig`, only its SHA-256.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::edid::{self, Edid};

#[path = "inventory_oemtool.rs"]
pub mod oemtool;
#[path = "inventory_platform.rs"]
pub mod platform;
use perfy_model::inventory::{self, Item, Snapshot};
use perfy_model::time::{Clock, Timestamp};
use perfy_win::netpath::{self, NotLocal};
use perfy_win::{display, pci, reg, secdesc, sha256, vendor, volume};
use std::os::windows::io::AsHandle;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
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

fn displays(facts: &mut Facts) {
    match display::monitors() {
        Ok(monitors) => {
            facts.put("display.count", &monitors.len().to_string());
            for (i, m) in monitors.iter().enumerate() {
                let parsed = m.edid.as_deref().map(edid::parse);
                display_items(facts, i, parsed.as_ref().map(Option::as_ref));
            }
        }
        Err(e) => facts.put("display.error", &e.to_string()),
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

/// Dedicated memory below which an adapter without a hybrid flag counts as integrated: an APU's carve-out of
/// system memory (the integrated GPU here reports 2.0 GiB, the RX 9070 15.8 GiB); a discrete GPU with less
/// than 4 GiB would count as integrated [P].
pub const INTEGRATED_BELOW: u64 = 4 * GIB;

/// Discrete or integrated, from the D3DKMT adapter type (the hybrid flags of switchable laptops) or else the
/// dedicated memory size (analytics.md §3.1, §14 item 8).
pub fn gpu_kind(adapter_type: Option<u32>, dedicated: Option<u64>) -> Option<&'static str> {
    use perfy_win::d3dkmt::adapter_type::{HYBRID_DISCRETE, HYBRID_INTEGRATED};
    match (adapter_type, dedicated) {
        (Some(t), _) if t & HYBRID_INTEGRATED != 0 => Some("integrated"),
        (Some(t), _) if t & HYBRID_DISCRETE != 0 => Some("discrete"),
        (_, Some(d)) if d < INTEGRATED_BELOW => Some("integrated"),
        (_, Some(_)) => Some("discrete"),
        _ => None,
    }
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

/// The classifier's facts of the disks (analytics.md §3.1): model text (no serial number) and class.
pub fn disk_items(facts: &mut Facts, disks: &[(String, &str)]) {
    facts.put("disk.count", &disks.len().to_string());
    for (i, (model, class)) in disks.iter().enumerate() {
        facts.put(&format!("disk.{i}.model"), model);
        facts.put(&format!("disk.{i}.class"), class);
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
    let classes: Vec<(String, &str)> = disks.iter().map(|d| (d.model.clone(), d.class)).collect();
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

fn gpus(facts: &mut Facts) {
    let found = match crate::providers::gpu::inventory() {
        Ok(found) => found,
        Err(e) => return facts.put("gpu.error", &e.to_string()),
    };
    let mut gpus: Vec<_> = found.gpus.iter().collect();
    gpus.sort_by(|a, b| a.entity.as_str().cmp(b.entity.as_str()));
    facts.put("gpu.count", &gpus.len().to_string());
    for (i, g) in gpus.iter().enumerate() {
        let instance = g
            .adapter
            .pnp_key(0)
            .ok()
            .map(|key| perfy_win::d3dkmt::instance_id_from_key(&key).to_owned());
        let ven_dev = instance.as_deref().and_then(pci::parse_ven_dev);
        let vram = g.adapter.segment_sizes().ok().map(|s| s.dedicated_video);
        let largest_bar = instance
            .as_deref()
            .and_then(|id| pci::locate(id).ok())
            .and_then(|node| pci::memory_ranges(node).ok())
            .and_then(|ranges| ranges.iter().map(|r| r.len).max());
        gpu_items(facts, i, ven_dev, vram, largest_bar);
        let hags = g
            .adapter
            .wddm_2_7_caps()
            .ok()
            .map(|c| c & HAGS_ENABLED != 0);
        // One kind for the advisor and the classifier: hybrid flags, else the non-local budget (M2b.25).
        let kind = platform::gpu_kind(
            g.adapter.adapter_type().ok(),
            g.adapter.segment_group_sizes(0).ok().map(|s| s.non_local),
        );
        gpu_class_items(facts, i, Some(kind), vram, hags);
        gpu_name_item(facts, i, g.adapter.adapter_name().ok().as_deref());
    }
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

/// The network interfaces of the `net` provider (present hardware interfaces, one per GUID) with their entity
/// key and alias (UIR-23): `net.count`, then `net.N.entity` (`net/{guid}`, the join key of the `net` series) and
/// `net.N.alias`. The alias is the user's free text: escaped (`sanitize::text`) and cut to 256 bytes. A redacted
/// `perfy report` replaces both values of its change events by `<interface-alias>` (`perfy/src/cli/redact.rs`,
/// CR-R10-F01); exports carry no alias (an interface is named by its GUID's first group). The UI shows it.
pub fn net_items(facts: &mut Facts, interfaces: &[(String, String)]) {
    facts.put("net.count", &interfaces.len().to_string());
    for (i, (entity, alias)) in interfaces.iter().enumerate() {
        facts.put(&format!("net.{i}.entity"), entity);
        let alias = alias.trim();
        if !alias.is_empty() {
            facts.put(
                &format!("net.{i}.alias"),
                &perfy_model::sanitize::text(alias, 256),
            );
        }
    }
}

fn nets(facts: &mut Facts) {
    let named = match perfy_win::net::interfaces_named() {
        Ok(named) => named,
        Err(e) => return facts.put("net.error", &e.to_string()),
    };
    let mut kept: Vec<(String, String)> = Vec::new();
    for (iface, alias) in named.iter().filter(|(i, _)| crate::providers::net::keep(i)) {
        let Ok(entity) =
            perfy_model::identity::EntityKey::net(&crate::providers::net::guid_text(iface.guid))
        else {
            continue;
        };
        if !kept.iter().any(|(e, _)| e == entity.as_str()) {
            kept.push((entity.as_str().to_owned(), alias.clone()));
        }
    }
    kept.sort();
    net_items(facts, &kept);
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
/// Most file reads left waiting at once (each on a thread of its own); further reads are skipped meanwhile.
pub const MAX_WAITING_READS: usize = 2;

/// File reads started on a worker and not ended yet.
static WAITING_READS: AtomicUsize = AtomicUsize::new(0);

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
    /// A reparse point, a second link, another final path, or an open or read error.
    Refused(String),
    /// Not done within the wait, or too many earlier reads still waiting ([`MAX_WAITING_READS`]).
    TimedOut,
}

/// Runs `read` on a worker thread and waits at most `wait` for it; a read still blocked then is left to end on its
/// own (its thread holds only the file handle it waits for).
pub fn read_with_wait(
    wait: Duration,
    read: impl FnOnce() -> FileRead + Send + 'static,
) -> FileRead {
    if WAITING_READS.fetch_add(1, Ordering::SeqCst) >= MAX_WAITING_READS {
        WAITING_READS.fetch_sub(1, Ordering::SeqCst);
        return FileRead::TimedOut;
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new()
        .name("perfy-inventory-read".to_owned())
        .spawn(move || {
            let _ = tx.send(read());
            WAITING_READS.fetch_sub(1, Ordering::SeqCst);
        });
    if let Err(e) = spawned {
        WAITING_READS.fetch_sub(1, Ordering::SeqCst);
        return FileRead::Refused(format!("read thread: {e}"));
    }
    rx.recv_timeout(wait).unwrap_or(FileRead::TimedOut)
}

/// Reads the file `path` (a plain local drive path) through `fsobj::open_file`, without following a reparse point
/// and refusing a second link or another final path, within [`FILE_WAIT`]; more than `max` bytes is `TooLarge`.
pub fn read_file_no_follow(path: &str, max: usize) -> FileRead {
    let path = path.to_owned();
    read_with_wait(FILE_WAIT, move || {
        match perfy_win::fsobj::open_file(&path) {
            Ok(None) => FileRead::Absent,
            Ok(Some(mut file)) => match file.read_limited(max) {
                Ok(Some(bytes)) => FileRead::Bytes(bytes),
                Ok(None) => FileRead::TooLarge,
                Err(e) => FileRead::Refused(e.to_string()),
            },
            Err(perfy_win::vendor::Refusal::NotAFile) => FileRead::NotAFile,
            Err(e) => FileRead::Refused(e.to_string()),
        }
    })
}

// --- .wslconfig -------------------------------------------------------------------------------------------

/// The `.wslconfig` fact for a user profile folder (`None`: no profile, or a service profile under the
/// Windows folder, which has no WSL configuration): `sha256:<hex>`, `absent`, `too large` or `unreadable`;
/// a profile on a network share or drive (roaming or redirected profiles) is never opened (BC-74) and gives
/// `network path: not checked`.
pub fn wslconfig_value(profile: Option<&str>) -> String {
    wslconfig_value_with(profile, netpath::check)
}

/// [`wslconfig_value`] with the local-path check as a parameter (tests).
pub fn wslconfig_value_with(
    profile: Option<&str>,
    local: impl Fn(&str) -> Result<(), NotLocal>,
) -> String {
    let Some(profile) = profile else {
        return "no user profile".to_owned();
    };
    if let Err(n) = local(profile) {
        return n.text().to_owned();
    }
    if is_windows_folder(profile) {
        return "no user profile".to_owned();
    }
    let path = std::path::Path::new(profile).join(".wslconfig");
    // The user owns the file: no reparse point or second link is followed, and an oplock cannot hold the
    // snapshot (R14-F01).
    match read_file_no_follow(&path.to_string_lossy(), MAX_WSLCONFIG) {
        FileRead::Absent => "absent".to_owned(),
        FileRead::TooLarge => "too large".to_owned(),
        FileRead::Bytes(bytes) => format!(
            "sha256:{}",
            sha256::hex(&sha256::sha256(&bytes)).to_ascii_lowercase()
        ),
        FileRead::NotAFile | FileRead::Refused(_) | FileRead::TimedOut => "unreadable".to_owned(),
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
/// local and domain accounts (identifiers), the SID itself otherwise.
pub fn trustee(sid: &str) -> String {
    match sid {
        "S-1-1-0" => "Everyone".to_owned(),
        "S-1-5-11" => "Authenticated Users".to_owned(),
        "S-1-5-32-545" => "Users".to_owned(),
        "S-1-5-32-546" => "Guests".to_owned(),
        "S-1-5-4" => "Interactive".to_owned(),
        "S-1-3-0" => "Creator Owner".to_owned(),
        "S-1-15-2-1" => "All Application Packages".to_owned(),
        s if s.starts_with("S-1-5-21-") => "a local or domain account".to_owned(),
        s => s.to_owned(),
    }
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
    let volume_root = dir.trim_end_matches('\\').len() == 2;
    match secdesc::admin_only(&d, volume_root) {
        Err(secdesc::AclProblem::WritableBy { .. }) => {
            match service_holders(&d, secdesc::WRITE_RIGHTS) {
                Some(services) => PathAcl::ServiceOnly(services.join(", ")),
                None => acl_of(secdesc::admin_only(&d, volume_root)),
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
    displays(&mut facts);
    gpus(&mut facts);
    nets(&mut facts);
    disks(&mut facts);
    pagefile(&mut facts);
    facts.put(
        "wsl.config",
        &wslconfig_value(std::env::var("USERPROFILE").ok().as_deref()),
    );
    path_hygiene(&mut facts);
    platform::smbios(&mut facts);
    oemtool::oem_tools(&mut facts);
    platform::microcode(&mut facts);
    platform::cpu_topology(&mut facts);
    platform::emi(&mut facts);
    platform::power_plan(&mut facts);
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

/// Requests an inventory snapshot (resume, device change, agent facts); cloneable and usable from any thread.
#[derive(Clone)]
pub struct InventoryTrigger(mpsc::Sender<Message>);

impl InventoryTrigger {
    /// Requests a snapshot after an OS event (resume, device change).
    pub fn request(&self) {
        let _ = self.0.send(Message::Trigger(Cause::Event));
    }

    /// Requests a snapshot after a change of the console session agent's facts: at most one such snapshot per
    /// [`Pacing::facts_interval`] (SG3AR-F02); a change within it goes into the next allowed snapshot.
    pub fn facts_changed(&self) {
        let _ = self.0.send(Message::Trigger(Cause::Facts));
    }
}

/// The inventory thread; dropping it stops the thread after the snapshot in progress.
pub struct InventoryTask {
    sender: mpsc::Sender<Message>,
    thread: Option<JoinHandle<()>>,
}

impl InventoryTask {
    pub fn trigger(&self) -> InventoryTrigger {
        InventoryTrigger(self.sender.clone())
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
        }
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

    /// When the next snapshot is due.
    fn deadline(&self) -> Duration {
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

    /// Records the snapshot taken at `now`: whatever was due, it includes the latest facts.
    fn taken(&mut self, now: Duration) {
        let facts_due = self.facts_pending && now >= self.facts_allowed_at();
        if facts_due || self.burst.is_some_and(|b| b.facts) {
            self.last_facts = Some(now);
        }
        self.next_periodic = now.saturating_add(self.pacing.period);
        self.burst = None;
        self.facts_pending = false;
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
    start: std::time::Instant,
}

impl Waiter for ChannelWaiter {
    fn now(&self) -> Duration {
        self.start.elapsed()
    }

    fn wait(&mut self, timeout: Duration) -> Option<Message> {
        match self.receiver.recv_timeout(timeout) {
            Ok(m) => Some(m),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Message::Stop),
        }
    }
}

/// The inventory thread's loop: a snapshot at once, then as [`Schedule`] says, until `Stop`.
fn run(
    waiter: &mut impl Waiter,
    pacing: Pacing,
    clock: &dyn Clock,
    take: impl Fn(Timestamp) -> Snapshot,
    mut sink: impl FnMut(Snapshot),
) {
    // AGENTS.md §15: a snapshot that panics (a device or table read on unexpected data) is skipped; the next
    // one is taken on schedule. The panic hook has logged it.
    let mut snap = || {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            sink(take(clock.now_utc()));
        }));
    };
    snap();
    let mut schedule = Schedule::new(pacing, waiter.now());
    loop {
        let now = waiter.now();
        let deadline = schedule.deadline();
        if now >= deadline {
            snap();
            schedule.taken(waiter.now());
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
    let thread = std::thread::Builder::new()
        .name("perfy-inventory".to_owned())
        .spawn(move || {
            let mut waiter = ChannelWaiter {
                receiver,
                start: std::time::Instant::now(),
            };
            run(&mut waiter, pacing, &*clock, take, sink);
        })?;
    Ok(InventoryTask {
        sender,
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
