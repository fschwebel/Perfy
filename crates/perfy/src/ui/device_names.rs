//! Display names of devices from the inventory snapshot (LUI-07, LUI-30): a GPU by its driver name instead of its
//! PCI ids ("AMD Radeon RX 9070" for `1002:7550`), a disk by its model, drive letters and medium
//! ("C: WD_BLACK SN850X 4000GB (NVMe)"), a network adapter by its alias. The caller keeps the identifier for the
//! hover text.
//!
//! One helper for every page: Advice and Compare name the devices of their limiter shares with it, Now and Timeline
//! name their entities with it. Without an inventory, or for a device it does not list, every lookup returns `None`
//! and the caller keeps its own name.
//!
//! The inventory keys read (`perfy_collect::inventory`): `gpu.N.device` (`VVVV:DDDD`), `gpu.N.name`, `gpu.N.kind`;
//! `disk.N.model`, `disk.N.class` (`nvme`, `ssd`, `hdd`, `unknown`) and `disk.N.volumes` (drive letters, `C: D:`,
//! when the collector writes them) and `disk.N.system` (`yes` on the disk holding the Windows volume); `net.N.entity`
//! and `net.N.alias`. Values are escaped (`sanitize::text`). The CPU facts (`cpu.vendor`, `cpu.pkgP.ccdC.kind`,
//! `.l3_bytes`) name the CPU's core groups where a page words them (the Timeline's tags, CP2-11).
//!
//! LE-11 (DEC-173): the service appends the last-known names of the GPUs and network adapters the snapshot no
//! longer lists, from older snapshots, as `gone.gpu.N.device`, `gone.gpu.N.name`, `gone.gpu.N.kind`,
//! `gone.net.N.entity` and `gone.net.N.alias` (`perfy_collector::ipc::last_names`). A removed GPU is then named by
//! its model ("AMD Radeon 780M Graphics (integrated, not present)") instead of its PCI ids; without them (an older
//! service, an empty store, a failed read) it keeps "AMD GPU 1002:13C0 (not present)". They are escaped like the
//! other values.

use crate::ui::cpu_view::CpuFacts;
use perfy_analyze::mapper::same_disk_model;
use perfy_model::identity::unescape_part;
use perfy_model::sanitize;
use perfy_wire::ui::InventorySnapshot;

/// Longest shown name, bytes.
const MAX_NAME: usize = 120;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Gpu {
    device: Option<String>,
    name: Option<String>,
    kind: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Disk {
    model: Option<String>,
    class: Option<String>,
    volumes: Option<String>,
    /// `disk.N.system` = "yes": the disk holds the Windows volume.
    system: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Net {
    entity: Option<String>,
    alias: Option<String>,
}

/// The devices of an inventory snapshot, by instance.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceNames {
    gpus: Vec<Gpu>,
    disks: Vec<Disk>,
    nets: Vec<Net>,
    /// The last-known GPUs and adapters the snapshot no longer lists (`gone.*`, LE-11).
    gone_gpus: Vec<Gpu>,
    gone_nets: Vec<Net>,
    /// The CPU facts of the same snapshot ([`DeviceNames::cpu`]).
    cpu: CpuFacts,
    /// The network adapters' entity keys (`net/{guid}`) in the catalogue's order ([`DeviceNames::with_adapters`]);
    /// empty without a catalogue.
    adapters: Vec<String>,
    /// The numbers of the catalogue's drives whose names carry one ([`DeviceNames::with_drive_numbers`],
    /// [`drive_numbers`]); empty without a catalogue.
    drive_numbers: std::collections::BTreeMap<String, usize>,
}

/// The slot of instance `n`, the list grown to hold it (at most 64 instances of a kind).
fn slot<T: Default>(list: &mut Vec<T>, n: usize) -> Option<&mut T> {
    if n >= 64 {
        return None;
    }
    if list.len() <= n {
        list.resize_with(n + 1, T::default);
    }
    list.get_mut(n)
}

/// `gpu.3.name` → ("gpu", 3, "name").
fn split_key(key: &str) -> Option<(&str, usize, &str)> {
    let mut parts = key.splitn(3, '.');
    let family = parts.next()?;
    let n = parts.next()?.parse().ok()?;
    Some((family, n, parts.next()?))
}

/// The display word of a disk class.
pub fn disk_class(class: &str) -> Option<&'static str> {
    match class {
        "nvme" => Some("NVMe"),
        "ssd" => Some("SSD"),
        "hdd" => Some("HDD"),
        _ => None,
    }
}

/// Whether a drive class of the inventory (`disk.N.class`) is a solid-state drive, NVMe or SATA SSD (DEC-182): its
/// active time counts every outstanding request, so it reads 100 % far below what the drive can do. `hdd`,
/// `unknown` and any other text are not (the window then keeps active time, as without an inventory).
pub fn is_solid_state(class: &str) -> bool {
    matches!(class, "nvme" | "ssd")
}

/// A driver's GPU name without trademark signs ("AMD Radeon(TM) Graphics" → "AMD Radeon Graphics").
pub(crate) fn clean_gpu_name(name: &str) -> String {
    let mut out = name.to_owned();
    for mark in ["(TM)", "(tm)", "(R)", "(r)", "\u{2122}", "\u{ae}"] {
        out = out.replace(mark, "");
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The PCI vendor and device ids of a GPU entity key (`gpu/PCI%5CVEN_1002&DEV_7550...` → `1002:7550`).
pub fn gpu_pci_id(entity: &str) -> Option<String> {
    let part = entity.strip_prefix("gpu/")?;
    let id = unescape_part(part)?.to_ascii_uppercase();
    let field = |name: &str| {
        id.split(['\\', '&'])
            .find_map(|f| f.strip_prefix(name))
            .map(|v| v.chars().take(4).collect::<String>())
    };
    Some(format!("{}:{}", field("VEN_")?, field("DEV_")?))
}

/// The first 8 hex digits of an interface GUID, in lower case, when a network code's instance is the collector's
/// identifier-free label of an adapter (`{90d4b67a...}`, `perfy_collector::timeline::entity_label`: the Timeline's
/// and Sessions' codes); `None` for any other instance, such as the adapter's kind that Compare and Advice send
/// (`Wi-Fi`, `wired`; item 302).
pub fn net_code_digits(rest: &str) -> Option<String> {
    let hex = rest.trim().strip_prefix('{')?.strip_suffix("...}")?;
    (hex.len() == 8 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| hex.to_ascii_lowercase())
}

/// Whether the instance of a network code starts with a brace: the collector's first 8 hex digits of the adapter's
/// GUID ([`net_code_digits`]) or any other braced text, cut or not, the shape of an interface identifier, which the
/// window never shows (DEC-218). The adapter's kind that Compare and Advice send (`Wi-Fi`, `wired`) is not.
pub fn net_code_identifier(rest: &str) -> bool {
    rest.trim().starts_with('{')
}

/// The model of a disk entity key (`disk/<model>/<serial>`).
fn disk_model_of(entity: &str) -> Option<String> {
    let mut parts = entity.strip_prefix("disk/")?.split('/');
    unescape_part(parts.next()?)
}

/// A model as `same_disk_model` compares it: its words joined by one space.
fn model_words(model: &str) -> String {
    model.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The catalogue's drives (`drives`, entity keys `disk/<model>/<serial>` in the catalogue's order) grouped by model
/// (compared word by word, `same_disk_model`), each group's keys once, in that order; keys that are no drive's are
/// left out. One pass over the catalogue (BC-3041 m5: a lookup per name scanned the catalogue).
pub fn drives_by_model(drives: &[String]) -> std::collections::BTreeMap<String, Vec<String>> {
    let mut groups: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    let mut seen: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for key in drives {
        if !seen.insert(key.as_str()) {
            continue;
        }
        if let Some(model) = disk_model_of(key) {
            groups
                .entry(model_words(&model))
                .or_default()
                .push(key.clone());
        }
    }
    groups
}

/// The numbers of the catalogue's drives (`drives`, in the catalogue's order) whose names carry one, from 1 by their
/// places among the drives of their model (BC-3041): two drives of one model differ by their serial numbers only,
/// which the window never shows (DEC-218), so they are told apart by this number ("WD_BLACK SN850X 4000GB #2"). A
/// drive alone of its model has none. While the inventory (`names`) lists a single disk of a model, that disk's name
/// and letters go to the one drive of the model still collected (`past` is false for it alone), when there is one,
/// and only the others are numbered: they are past keys of a drive the collector once keyed otherwise, or drives
/// unplugged since. When it cannot tell which one is collected (none or several are; or more than [`PRESENCE_MAX`]
/// drives of the model, whose presence is not asked), all of them are numbered. `past` is asked only then.
pub fn drive_numbers(
    drives: &[String],
    names: &DeviceNames,
    past: impl Fn(&str) -> bool,
) -> std::collections::BTreeMap<String, usize> {
    let mut out = std::collections::BTreeMap::new();
    for (model, keys) in drives_by_model(drives) {
        if keys.len() < 2 {
            continue;
        }
        let listed = names
            .disks
            .iter()
            .filter(|d| {
                d.model
                    .as_deref()
                    .is_some_and(|listed| same_disk_model(listed, &model))
            })
            .count();
        let present: Option<&String> = if listed == 1 && keys.len() <= PRESENCE_MAX {
            let mut collected = keys.iter().filter(|k| !past(k));
            match (collected.next(), collected.next()) {
                (Some(one), None) => Some(one),
                _ => None,
            }
        } else {
            None
        };
        for (i, key) in keys.iter().enumerate() {
            if Some(key) != present {
                out.insert(key.clone(), i.saturating_add(1));
            }
        }
    }
    out
}

/// The most drives of one model whose presence [`drive_numbers`] asks (each answer reads the model's series).
pub const PRESENCE_MAX: usize = 8;

impl DeviceNames {
    /// The devices of `(key, value)` inventory items.
    pub fn from_items<'a>(items: impl IntoIterator<Item = (&'a str, &'a str)>) -> DeviceNames {
        let mut names = DeviceNames::default();
        let mut cpu = Vec::new();
        for (key, value) in items {
            if key == "cpu.vendor" || key.starts_with("cpu.pkg") {
                cpu.push((key, value));
                continue;
            }
            // LE-11: the last-known devices the snapshot no longer lists.
            let (gone, key) = match key.strip_prefix("gone.") {
                Some(rest) => (true, rest),
                None => (false, key),
            };
            let Some((family, n, field)) = split_key(key) else {
                continue;
            };
            let value = Some(sanitize::text(value.trim(), MAX_NAME)).filter(|v| !v.is_empty());
            let (gpus, nets) = if gone {
                (&mut names.gone_gpus, &mut names.gone_nets)
            } else {
                (&mut names.gpus, &mut names.nets)
            };
            match family {
                "gpu" => {
                    if let Some(g) = slot(gpus, n) {
                        match field {
                            "device" => g.device = value.map(|v| v.to_ascii_uppercase()),
                            "name" => g.name = value,
                            "kind" => g.kind = value,
                            _ => {}
                        }
                    }
                }
                "disk" if !gone => {
                    if let Some(d) = slot(&mut names.disks, n) {
                        match field {
                            "model" => d.model = value,
                            "class" => d.class = value,
                            "volumes" => d.volumes = value,
                            "system" => d.system = value.as_deref() == Some("yes"),
                            _ => {}
                        }
                    }
                }
                "net" => {
                    if let Some(i) = slot(nets, n) {
                        match field {
                            "entity" => i.entity = value,
                            "alias" => i.alias = value,
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        names.cpu = CpuFacts::from_items(cpu);
        names
    }

    /// The devices with the network adapters of the catalogue, by their entity keys in its order
    /// (`Model::adapter_order`): an adapter without an alias is then numbered by its place there, as Measurements
    /// labels it ("Network adapter 2"), in every list of the window ([`DeviceNames::adapter_number`], item 302).
    pub fn with_adapters(mut self, keys: Vec<String>) -> DeviceNames {
        self.adapters = keys;
        self
    }

    /// The devices with the numbers of the catalogue's drives whose names carry one ([`drive_numbers`], BC-3041), the
    /// ones Measurements' labels carry (`Model::drive_numbers`), so that every page names a drive alike.
    pub fn with_drive_numbers(
        mut self,
        numbers: std::collections::BTreeMap<String, usize>,
    ) -> DeviceNames {
        self.drive_numbers = numbers;
        self
    }

    /// The models whose numbered drives cannot be matched to the disks the inventory lists (BC-3041, review m1): two
    /// or more disks of the model listed, with their letters, and two or more of its drives numbered, with their
    /// numbers in order. The inventory reads no serial number, so which number holds which letters is not known;
    /// Components says so under its Storage details. Models sorted, each once.
    pub fn unmatched_drives(&self) -> Vec<(String, Vec<usize>)> {
        let mut by_model: std::collections::BTreeMap<String, Vec<usize>> =
            std::collections::BTreeMap::new();
        for (key, n) in &self.drive_numbers {
            if let Some(model) = disk_model_of(key) {
                by_model.entry(model_words(&model)).or_default().push(*n);
            }
        }
        by_model
            .into_iter()
            .filter(|(model, numbers)| {
                let listed = self
                    .disks
                    .iter()
                    .filter(|d| {
                        d.model
                            .as_deref()
                            .is_some_and(|listed| same_disk_model(listed, model))
                    })
                    .count();
                listed >= 2 && numbers.len() >= 2
            })
            .map(|(model, mut numbers)| {
                numbers.sort_unstable();
                (sanitize::text(&model, MAX_NAME), numbers)
            })
            .collect()
    }

    /// The name of a drive that has a number ([`drive_numbers`]): its model, its number among the drives of that model
    /// and its medium, "WD_BLACK SN850X 4000GB #2 (NVMe)", never its letters, which the inventory gives per model and
    /// cannot attribute to one of them (it holds no serial number); `None` for a drive without a number.
    fn numbered_drive(&self, key: &str) -> Option<String> {
        let n = *self.drive_numbers.get(key)?;
        let model = sanitize::text(disk_model_of(key)?.trim(), MAX_NAME);
        let class = self
            .disk_of_model(&model)
            .and_then(|d| d.class.as_deref())
            .and_then(disk_class);
        Some(match class {
            Some(c) => format!("{model} #{n} ({c})"),
            None => format!("{model} #{n}"),
        })
    }

    /// The number of the adapter `entity` (`net/{guid}`, in any case) among the catalogue's adapters, from 1, as
    /// Measurements labels it ("Network adapter 2"); `None` for an adapter the catalogue does not hold and without a
    /// catalogue.
    pub fn adapter_number(&self, entity: &str) -> Option<usize> {
        let at = self
            .adapters
            .iter()
            .position(|k| k.eq_ignore_ascii_case(entity))?;
        at.checked_add(1)
    }

    /// [`DeviceNames::adapter_number`] of the adapter a network code names by the first 8 hex digits of its GUID
    /// ([`net_code_digits`]), when a single adapter of the catalogue has them; `None` otherwise.
    pub fn adapter_number_by_code(&self, rest: &str) -> Option<usize> {
        let prefix = format!("net/{{{}", net_code_digits(rest)?);
        let mut found = self
            .adapters
            .iter()
            .enumerate()
            .filter(|(_, k)| k.to_ascii_lowercase().starts_with(&prefix));
        let (at, _) = found.next()?;
        if found.next().is_some() {
            return None;
        }
        at.checked_add(1)
    }

    /// The devices without the aliases of the adapters, the user's free text (CR-R10-F01), for a text that leaves the
    /// window (`perfy report`): an adapter is then named by its resource only, "Network" (item 302).
    pub fn without_aliases(mut self) -> DeviceNames {
        for n in self.nets.iter_mut().chain(self.gone_nets.iter_mut()) {
            n.alias = None;
        }
        self
    }

    /// The CPU facts of the snapshot, which name its core groups ("CCD 0", "P-cores"); without facts the
    /// words of a CPU with CCDs, as every page reads an old snapshot.
    pub fn cpu(&self) -> &CpuFacts {
        &self.cpu
    }

    /// The devices of a snapshot; none without one.
    pub fn from_snapshot(snapshot: Option<&InventorySnapshot>) -> DeviceNames {
        snapshot.map_or_else(DeviceNames::default, |s| {
            DeviceNames::from_items(s.items.iter().map(|i| (i.key.as_str(), i.value.as_str())))
        })
    }

    /// The place of a GPU in a list by its PCI ids (`1002:7550`): 0 for a GPU the inventory lists as discrete, 1 for
    /// any other, so that the discrete GPU comes first whatever the names or ids sort to (H2-02, H2-12; Now and
    /// Sensors do the same through their entity headings).
    pub fn gpu_rank(&self, pci: &str) -> u8 {
        let pci = pci.trim().to_ascii_uppercase();
        let discrete = self.gpus.iter().any(|g| {
            g.device.as_deref() == Some(pci.as_str()) && g.kind.as_deref() == Some("discrete")
        });
        u8::from(!discrete)
    }

    /// How many GPUs the snapshot lists with the PCI vendor id `vendor` (`1002`); `None` when that cannot be counted:
    /// no GPU listed, or a GPU listed without its ids (it may be one of that vendor; review of item 309, minor 7).
    pub fn gpu_count_of_vendor(&self, vendor: &str) -> Option<usize> {
        if self.gpus.is_empty() || self.gpus.iter().any(|g| g.device.is_none()) {
            return None;
        }
        let vendor = vendor.trim().to_ascii_uppercase();
        Some(
            self.gpus
                .iter()
                .filter(|g| {
                    g.device
                        .as_deref()
                        .is_some_and(|d| d.split(':').next() == Some(vendor.as_str()))
                })
                .count(),
        )
    }

    /// Whether the inventory lists the GPU of these PCI ids (`1002:13C0`) as integrated.
    pub fn is_integrated_gpu(&self, pci: &str) -> bool {
        let pci = pci.trim().to_ascii_uppercase();
        self.gpus.iter().any(|g| {
            g.device.as_deref() == Some(pci.as_str()) && g.kind.as_deref() == Some("integrated")
        })
    }

    /// The name of a GPU by its PCI ids (`1002:7550`): its driver name, "(integrated)" added for an integrated
    /// GPU whose name does not say so. `None` when no listed GPU has these ids or has no name.
    pub fn gpu_by_pci(&self, pci: &str) -> Option<String> {
        let pci = pci.trim().to_ascii_uppercase();
        let g = self
            .gpus
            .iter()
            .find(|g| g.device.as_deref() == Some(pci.as_str()))?;
        let name = clean_gpu_name(g.name.as_deref()?);
        let integrated = g.kind.as_deref() == Some("integrated")
            && !name.to_ascii_lowercase().contains("integrated");
        Some(if integrated {
            format!("{name} (integrated)")
        } else {
            name
        })
    }

    /// The first disk the inventory lists with the model `model`, the model of an entity key or of a code, compared
    /// word by word (`perfy_analyze::mapper::same_disk_model`): the key collapses the whitespace runs that
    /// `disk.N.model` keeps, so a connected drive with a double space in its ids was taken as absent (BC-2952).
    fn disk_of_model(&self, model: &str) -> Option<&Disk> {
        self.disks.iter().find(|d| {
            d.model
                .as_deref()
                .is_some_and(|listed| same_disk_model(listed, model))
        })
    }

    /// The drive letters of the disk of model `model` when the inventory lists a single disk of that model; with two
    /// or more, which letters are whose cannot be told (the inventory holds no serial number), and none are given
    /// (BC-3041: both drives read the first one's letters).
    fn letters_of(&self, model: &str) -> Option<&str> {
        let mut of = self.disks.iter().filter(|d| {
            d.model
                .as_deref()
                .is_some_and(|listed| same_disk_model(listed, model))
        });
        let d = of.next()?;
        if of.next().is_some() {
            return None;
        }
        d.volumes.as_deref()
    }

    /// The name of a disk by its model: "C: D: <model> (NVMe)" with the drive letters when the inventory lists
    /// them for the one disk of that model, else "<model> (HDD)"; the model alone for an unknown medium. `None` when
    /// no disk has this model.
    pub fn disk_by_model(&self, model: &str) -> Option<String> {
        let model = model.trim();
        let d = self.disk_of_model(model)?;
        let mut name = String::new();
        if let Some(v) = self.letters_of(model) {
            name.push_str(v);
            name.push(' ');
        }
        name.push_str(model);
        if let Some(c) = d.class.as_deref().and_then(disk_class) {
            name.push_str(&format!(" ({c})"));
        }
        Some(name)
    }

    /// Whether the inventory lists the disk `entity` (`disk/<model>/<serial>`, joined on its model) as an NVMe or
    /// SATA SSD ([`is_solid_state`]); `false` for a hard disk, an unknown class, a disk the inventory does not list
    /// and an entity that is not a disk.
    pub fn is_solid_state_disk(&self, entity: &str) -> bool {
        self.disk_class_of(entity).is_some_and(is_solid_state)
    }

    /// The inventory class (`disk.N.class`) of the disk `entity` (`disk/<model>/<serial>`, joined on its model);
    /// `None` for a disk the inventory does not list or lists without a class, and for an entity that is not a disk.
    pub fn disk_class_of(&self, entity: &str) -> Option<&str> {
        self.disk_of_model(&disk_model_of(entity)?)
            .and_then(|d| d.class.as_deref())
    }

    /// The short name of a disk by its model for the limiter line (DEC-128): "Disk D: (HDD)", the letters (of the one
    /// disk of that model, [`DeviceNames::letters_of`]) and the medium without the model; `None` when no disk has this
    /// model.
    pub fn disk_short(&self, model: &str) -> Option<String> {
        let d = self.disk_of_model(model)?;
        let mut name = "Disk".to_owned();
        if let Some(v) = self.letters_of(model) {
            name.push(' ');
            name.push_str(v);
        }
        if let Some(c) = d.class.as_deref().and_then(disk_class) {
            name.push_str(&format!(" ({c})"));
        }
        Some(name)
    }

    /// The label of the drive `key` (`disk/<model>/<serial>`) as its resource lane reads (LD-08): its letters and
    /// medium, "Disk D: (HDD)", for a drive the inventory lists with drive letters; `None` otherwise, and for a drive
    /// with a number among the drives of its model ([`drive_numbers`]).
    pub fn disk_label(&self, key: &str) -> Option<String> {
        if self.drive_numbers.contains_key(key) {
            return None;
        }
        let short = self.disk_short(&disk_model_of(key)?)?;
        short.contains(':').then_some(short)
    }

    /// Whether the inventory lists the device of the entity key `key`, decided before any fact of the device is read
    /// (BC-2952): a GPU by its PCI ids, a drive by the model its key holds, an adapter by its key. An inventory that
    /// lists no device of the kind (no GPU ids, no drive models, no adapters; no inventory at all) leaves every device
    /// of that kind in, and an entity that is no device (the CPU, memory) is always in.
    pub fn lists_device(&self, key: &str) -> bool {
        match key.split('/').next() {
            Some("gpu") => {
                !self.gpus.iter().any(|g| g.device.is_some())
                    || gpu_pci_id(key).is_some_and(|pci| self.lists_gpu(&pci))
            }
            Some("disk") => {
                !self.disks.iter().any(|d| d.model.is_some())
                    || disk_model_of(key).is_some_and(|model| self.disk_of_model(&model).is_some())
            }
            Some("net") => !self.nets.iter().any(|n| n.entity.is_some()) || self.lists_net(key),
            _ => true,
        }
    }

    /// The device of the classifier's resource `kind` on the entity `key`, as the Limited-by lane and Explain's
    /// verdict name it after the resource's word (`glossary::share_name_with` on the collector's code, BC-2999): a GPU
    /// by its inventory name, "AMD Radeon RX 9070" (one the inventory no longer lists by its last-known name, LE-11);
    /// a drive by its letters, model and medium, "D: ST8000DM004-2CX188 (HDD)", or by the model its key holds when the
    /// inventory does not list it, "CBM Flash Disk", never by its serial number, and one of two drives of one model by
    /// its number among them, "WD_BLACK SN850X 4000GB #2 (NVMe)" (BC-3041); an adapter by its alias, "Wi-Fi". `None`
    /// for a device the window knows by an identifier only (a GPU by its PCI ids, an adapter by its interface GUID),
    /// for a resource that is no device, and for a key of another kind of device.
    pub fn resource_device(
        &self,
        kind: perfy_analyze::score::ResourceKind,
        key: &str,
    ) -> Option<String> {
        use perfy_analyze::score::ResourceKind as K;
        match (kind, key.split('/').next()?) {
            (K::Gpu | K::Vram, "gpu") | (K::Net, "net") => self.entity(key),
            (K::Disk, "disk") => {
                let model = disk_model_of(key)?;
                self.numbered_drive(key)
                    .or_else(|| self.disk_by_model(&model))
                    .or_else(|| {
                        Some(sanitize::text(model.trim(), MAX_NAME)).filter(|m| !m.is_empty())
                    })
            }
            _ => None,
        }
    }

    /// The name of the limiting device in the limiter line: a GPU as [`DeviceNames::entity`] with its resource
    /// ("GPU AMD Radeon RX 9070"), a disk by letter and medium ("Disk D: (HDD)"), one of two drives of one model by
    /// its model and number ("Disk WD_BLACK SN850X 4000GB #2 (NVMe)"), an adapter by its alias with "Network", one
    /// without an alias by its place among the catalogue's adapters ("Network adapter 2", BC-3041); `None` for other
    /// entities and unnamed devices.
    pub fn entity_short(
        &self,
        key: &str,
        kind: perfy_analyze::score::ResourceKind,
    ) -> Option<String> {
        use perfy_analyze::score::ResourceKind;
        match key.split('/').next()? {
            "disk" => match self.numbered_drive(key) {
                Some(name) => Some(format!("Disk {name}")),
                None => self.disk_short(&disk_model_of(key)?),
            },
            "gpu" => {
                let name = self.entity(key)?;
                Some(match kind {
                    ResourceKind::Vram => format!("VRAM {name}"),
                    _ => format!("GPU {name}"),
                })
            }
            "net" => match self.entity(key) {
                Some(n) => Some(format!("Network {n}")),
                None => self
                    .adapter_number(key)
                    .map(|n| format!("Network adapter {n}")),
            },
            _ => None,
        }
    }

    /// Where the disk `entity` (`disk/<model>/<serial>`) comes in a list of drives (LUI-51, LUI-17): the system
    /// drive first, then by its first drive letter; drives without letters, and disks the inventory does not list,
    /// after them (the caller keeps their order).
    pub fn disk_rank(&self, entity: &str) -> (bool, String) {
        let d = disk_model_of(entity).and_then(|model| self.disk_of_model(&model));
        let letter = d
            .and_then(|d| d.volumes.as_deref())
            .and_then(|v| v.split_whitespace().next())
            .map_or_else(|| "~".to_owned(), str::to_ascii_uppercase);
        (!d.is_some_and(|d| d.system), letter)
    }

    /// The alias of a network adapter by its entity key (`net/{guid}`).
    pub fn net_by_entity(&self, entity: &str) -> Option<String> {
        self.nets
            .iter()
            .find(|n| n.entity.as_deref() == Some(entity))?
            .alias
            .clone()
    }

    /// The name of an entity key: a GPU (`gpu/...`), a disk (`disk/<model>/<serial>`; one of two drives of one model
    /// by its number among them, BC-3041) or a network adapter (`net/{guid}`); a GPU or adapter the snapshot no longer
    /// lists by its last-known name, without a mark (a limiter of an earlier time named it; LE-11); `None` for other
    /// entities and devices the inventory does not name.
    pub fn entity(&self, key: &str) -> Option<String> {
        match key.split('/').next()? {
            "gpu" => self
                .gpu_by_pci(&gpu_pci_id(key)?)
                .or_else(|| self.last_known_name(key)),
            "disk" => self
                .numbered_drive(key)
                .or_else(|| self.disk_by_model(&disk_model_of(key)?)),
            "net" => self
                .net_by_entity(key)
                .or_else(|| self.last_known_name(key)),
            _ => None,
        }
    }

    /// The name of the device a share or limiter code names after its resource code: a PCI id (`1002:7550`) for a
    /// GPU or VRAM share (a GPU the snapshot no longer lists by its last-known name, LE-11), a model for a disk share,
    /// the first 8 hex digits of an interface GUID for a network share (`{90d4b67a...}`, [`DeviceNames::net_by_code`])
    /// (`ResourceKind` is the caller's).
    pub fn of_share(&self, kind: perfy_analyze::score::ResourceKind, rest: &str) -> Option<String> {
        use perfy_analyze::score::ResourceKind;
        match kind {
            ResourceKind::Gpu | ResourceKind::Vram => self.gpu_by_pci(rest).or_else(|| {
                let (name, integrated) = self.last_gpu(&rest.trim().to_ascii_uppercase())?;
                Some(Self::gpu_name_with(name, integrated, None))
            }),
            ResourceKind::Disk => self.disk_by_model(rest),
            ResourceKind::Net => self.net_by_code(rest),
            _ => None,
        }
    }

    /// The alias of the adapter a network code names by the first 8 hex digits of its interface GUID, the collector's
    /// identifier-free label (`NET {90d4b67a...}`, [`net_code_digits`]): the adapter of the snapshot with those
    /// digits, else one it no longer lists (LE-11), when a single adapter has them (BC-2999: the digits are no name).
    /// `None` otherwise.
    fn net_by_code(&self, rest: &str) -> Option<String> {
        let prefix = format!("net/{{{}", net_code_digits(rest)?);
        let alias = |list: &[Net]| {
            let mut found = list.iter().filter(|n| {
                n.entity
                    .as_deref()
                    .is_some_and(|e| e.to_ascii_lowercase().starts_with(&prefix))
            });
            let one = found.next()?;
            if found.next().is_some() {
                return None;
            }
            one.alias.clone()
        };
        alias(&self.nets).or_else(|| alias(&self.gone_nets))
    }

    /// Whether the inventory named no device at all.
    pub fn is_empty(&self) -> bool {
        self.gpus.is_empty() && self.disks.is_empty() && self.nets.is_empty()
    }

    /// Whether the snapshot lists the GPU with PCI ids `pci` (upper case).
    fn lists_gpu(&self, pci: &str) -> bool {
        self.gpus.iter().any(|g| g.device.as_deref() == Some(pci))
    }

    /// Whether the snapshot lists the adapter `entity` (`net/{guid}`, in any case).
    fn lists_net(&self, entity: &str) -> bool {
        self.nets.iter().any(|n| {
            n.entity
                .as_deref()
                .is_some_and(|e| e.eq_ignore_ascii_case(entity))
        })
    }

    /// The last-known name of a GPU (`gpu/...`) or adapter (`net/{guid}`) the snapshot does not list (LE-11), as the
    /// inventory gave it, and whether the GPU was integrated; `None` for a listed device, another entity, or one the
    /// service sent no name for.
    fn last_known(&self, key: &str) -> Option<(&str, bool)> {
        match key.split('/').next()? {
            "gpu" => self.last_gpu(&gpu_pci_id(key)?),
            "net" => {
                if self.lists_net(key) {
                    return None;
                }
                let n = self.gone_nets.iter().find(|n| {
                    n.entity
                        .as_deref()
                        .is_some_and(|e| e.eq_ignore_ascii_case(key))
                })?;
                Some((n.alias.as_deref()?, false))
            }
            _ => None,
        }
    }

    /// [`DeviceNames::last_known`] of the GPU with PCI ids `pci` (upper case).
    fn last_gpu(&self, pci: &str) -> Option<(&str, bool)> {
        if self.lists_gpu(pci) {
            return None;
        }
        let g = self
            .gone_gpus
            .iter()
            .find(|g| g.device.as_deref() == Some(pci))?;
        let integrated = g.kind.as_deref() == Some("integrated");
        Some((g.name.as_deref()?, integrated))
    }

    /// A last-known GPU name as a listed GPU is named ([`DeviceNames::gpu_by_pci`]), with `mark` inside the
    /// parentheses: "AMD Radeon 780M Graphics (integrated, not present)", "AMD Radeon RX 9070 (not present)".
    fn gpu_name_with(name: &str, integrated: bool, mark: Option<&str>) -> String {
        let name = clean_gpu_name(name);
        let integrated = integrated && !name.to_ascii_lowercase().contains("integrated");
        match (integrated, mark) {
            (true, Some(m)) => format!("{name} (integrated, {m})"),
            (true, None) => format!("{name} (integrated)"),
            (false, Some(m)) => format!("{name} ({m})"),
            (false, None) => name,
        }
    }

    /// The last-known name of a device the snapshot does not list, as a listed one of its kind is named ("AMD Radeon
    /// 780M Graphics (integrated)", "USB Ethernet"), for a device whose series still report; `None` as
    /// [`DeviceNames::last_known`].
    pub fn last_known_name(&self, key: &str) -> Option<String> {
        let (name, integrated) = self.last_known(key)?;
        Some(if key.starts_with("gpu/") {
            Self::gpu_name_with(name, integrated, None)
        } else {
            name.to_owned()
        })
    }

    /// The PCI-id name of a GPU entity key whose ids the inventory does not list while it lists GPUs: "AMD GPU
    /// 1002:13C0", by its PCI vendor where Perfy knows it. `None` for a listed GPU, another entity, or an inventory
    /// without GPU ids.
    fn unlisted_gpu(&self, key: &str) -> Option<String> {
        let pci = gpu_pci_id(key)?;
        let lists_any = self.gpus.iter().any(|g| g.device.is_some());
        if !lists_any || self.lists_gpu(&pci) {
            return None;
        }
        let vendor = match pci.split(':').next() {
            Some("1002") => "AMD ",
            Some("10DE") => "NVIDIA ",
            Some("8086") => "Intel ",
            _ => "",
        };
        Some(format!("{vendor}GPU {pci}"))
    }

    /// The name of a GPU (`gpu/...`) or adapter (`net/{guid}`) whose series the catalogue keeps while the inventory no
    /// longer lists it (a card removed, an integrated GPU turned off, a USB adapter unplugged; LE-11), marked as not
    /// present: by the last-known name the service sent ("AMD Radeon 780M Graphics (integrated, not present)", "USB
    /// Ethernet (not present)"), else a GPU by its PCI ids ("AMD GPU 1002:13C0 (not present)") while the inventory
    /// lists GPUs. `None` for a listed device, another entity, and an adapter without a last-known name.
    pub fn gone(&self, key: &str) -> Option<String> {
        const MARK: &str = "not present";
        match self.last_known(key) {
            Some((name, integrated)) if key.starts_with("gpu/") => {
                Some(Self::gpu_name_with(name, integrated, Some(MARK)))
            }
            Some((name, _)) => Some(format!("{name} ({MARK})")),
            None => self.unlisted_gpu(key).map(|n| format!("{n} ({MARK})")),
        }
    }

    /// The title of a gone device on a line that already says so (Now's "Not connected:" line, LE-11): its
    /// last-known name as the inventory gave it, the form of a GPU's heading on Now ("AMD Radeon 780M Graphics"),
    /// else a GPU's PCI-id name without the mark ("AMD GPU 1002:13C0"); `None` as [`DeviceNames::gone`].
    pub fn gone_title(&self, key: &str) -> Option<String> {
        match self.last_known(key) {
            Some((name, _)) => Some(name.to_owned()),
            None => self.unlisted_gpu(key),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_model::identity::EntityKey;

    /// LUI-51: drives sort with the system drive first, then by their first letter; a drive without letters, or one
    /// the inventory does not list, comes after them.
    #[test]
    fn drives_rank_system_first_then_by_letter() {
        let n = DeviceNames::from_items([
            ("disk.0.model", "Data HDD"),
            ("disk.0.volumes", "E:"),
            ("disk.1.model", "Boot SSD"),
            ("disk.1.volumes", "D: F:"),
            ("disk.1.system", "yes"),
            ("disk.2.model", "Old SSD"),
            ("disk.2.volumes", "C:"),
            ("disk.3.model", "Blank HDD"),
        ]);
        let key = |m: &str| {
            EntityKey::disk(m, "0001")
                .expect("disk")
                .as_str()
                .to_owned()
        };
        let mut drives = ["Blank HDD", "Unlisted", "Data HDD", "Old SSD", "Boot SSD"].map(key);
        drives.sort_by_cached_key(|e| n.disk_rank(e));
        assert_eq!(
            drives,
            ["Boot SSD", "Old SSD", "Data HDD", "Blank HDD", "Unlisted"].map(key)
        );
    }

    fn names() -> DeviceNames {
        DeviceNames::from_items([
            ("gpu.count", "2"),
            ("gpu.0.device", "1002:13c0"),
            ("gpu.0.name", "AMD Radeon(TM) Graphics"),
            ("gpu.0.kind", "integrated"),
            ("gpu.1.device", "1002:7550"),
            ("gpu.1.name", "AMD Radeon RX 9070"),
            ("gpu.1.kind", "discrete"),
            ("disk.count", "3"),
            ("disk.0.model", "SanDisk Ultra USB 3.0"),
            ("disk.0.class", "unknown"),
            ("disk.1.model", "WDC WD80EAZZ-00BKLB0"),
            ("disk.1.class", "hdd"),
            ("disk.2.model", "WD_BLACK SN850X 4000GB"),
            ("disk.2.class", "nvme"),
            ("disk.2.volumes", "C:"),
            ("net.0.entity", "net/{65616a6e-0000-0000-0000-000000000000}"),
            ("net.0.alias", "Wi-Fi"),
        ])
    }

    #[test]
    fn gpus_are_named_by_their_driver_name_not_their_pci_ids() {
        let n = names();
        assert_eq!(
            n.gpu_by_pci("1002:7550").as_deref(),
            Some("AMD Radeon RX 9070")
        );
        assert_eq!(
            n.gpu_by_pci("1002:13C0").as_deref(),
            Some("AMD Radeon Graphics (integrated)")
        );
        assert_eq!(n.gpu_by_pci("10DE:2684"), None);
        let key = EntityKey::gpu(r"PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_C0\4&1").expect("key");
        assert_eq!(gpu_pci_id(key.as_str()).as_deref(), Some("1002:7550"));
        assert_eq!(
            n.entity(key.as_str()).as_deref(),
            Some("AMD Radeon RX 9070")
        );
    }

    #[test]
    fn disks_are_named_by_letters_model_and_medium() {
        let n = names();
        assert_eq!(
            n.disk_by_model("WDC WD80EAZZ-00BKLB0").as_deref(),
            Some("WDC WD80EAZZ-00BKLB0 (HDD)")
        );
        assert_eq!(
            n.disk_by_model("WD_BLACK SN850X 4000GB").as_deref(),
            Some("C: WD_BLACK SN850X 4000GB (NVMe)")
        );
        assert_eq!(
            n.disk_by_model("SanDisk Ultra USB 3.0").as_deref(),
            Some("SanDisk Ultra USB 3.0")
        );
        let key = EntityKey::disk("WDC WD80EAZZ-00BKLB0", "0000").expect("key");
        assert_eq!(
            n.entity(key.as_str()).as_deref(),
            Some("WDC WD80EAZZ-00BKLB0 (HDD)")
        );
    }

    /// DEC-182 (NVME-TILE): NVMe and SATA SSDs read by their throughput; a hard disk, an unknown or garbage class
    /// and a missing class or inventory keep active time.
    #[test]
    fn only_nvme_and_ssd_classes_are_solid_state() {
        assert!(is_solid_state("nvme"));
        assert!(is_solid_state("ssd"));
        for other in [
            "hdd",
            "unknown",
            "",
            "NVMe",
            " ssd",
            "nvme\u{0}",
            "\u{202e}ssd",
        ] {
            assert!(!is_solid_state(other), "{other:?}");
        }
        let n = names();
        let key = |m: &str| EntityKey::disk(m, "0001").expect("key");
        assert!(n.is_solid_state_disk(key("WD_BLACK SN850X 4000GB").as_str()));
        assert!(!n.is_solid_state_disk(key("WDC WD80EAZZ-00BKLB0").as_str()));
        assert!(!n.is_solid_state_disk(key("SanDisk Ultra USB 3.0").as_str()));
        assert!(!n.is_solid_state_disk(key("Not Listed").as_str()));
        assert!(!n.is_solid_state_disk("cpu/pkg0"));
        assert!(
            !DeviceNames::from_snapshot(None)
                .is_solid_state_disk(key("WD_BLACK SN850X 4000GB").as_str())
        );
        // A model listed without a class.
        let unclassed = DeviceNames::from_items([("disk.0.model", "WD_BLACK SN850X 4000GB")]);
        assert!(!unclassed.is_solid_state_disk(key("WD_BLACK SN850X 4000GB").as_str()));
        let sata = DeviceNames::from_items([("disk.0.model", "SATA SSD"), ("disk.0.class", "ssd")]);
        assert!(sata.is_solid_state_disk(key("SATA SSD").as_str()));
    }

    #[test]
    fn adapters_are_named_by_their_alias_and_unknown_devices_by_nothing() {
        let n = names();
        assert_eq!(
            n.entity("net/{65616a6e-0000-0000-0000-000000000000}")
                .as_deref(),
            Some("Wi-Fi")
        );
        assert_eq!(n.entity("cpu/pkg0"), None);
        assert!(DeviceNames::from_snapshot(None).is_empty());
        assert_eq!(DeviceNames::default().gpu_by_pci("1002:7550"), None);
    }

    #[test]
    fn values_are_escaped_and_instances_bounded() {
        let n = DeviceNames::from_items([
            ("gpu.0.device", "1002:7550"),
            ("gpu.0.name", "GPU\u{202e}X"),
            ("gpu.999.name", "ignored"),
        ]);
        assert_eq!(n.gpu_by_pci("1002:7550").as_deref(), Some("GPU\\u{202e}X"));
        assert_eq!(n.gpus.len(), 1);
    }

    /// LE-11: a GPU whose series the catalogue keeps but the inventory no longer lists (the integrated GPU turned off)
    /// is named as not present, by its PCI vendor and ids when the service sent no last-known name; it read "GPU
    /// 1002:13C0". A listed GPU, even unnamed, and an inventory without GPU ids give nothing.
    #[test]
    fn a_gpu_the_inventory_no_longer_lists_is_named_as_not_present() {
        let gone = EntityKey::gpu(r"PCI\VEN_1002&DEV_13C0&SUBSYS_00000000&REV_00\0").expect("gpu");
        let n = DeviceNames::from_items([
            ("gpu.0.device", "1002:7550"),
            ("gpu.0.name", "AMD Radeon RX 9070"),
        ]);
        assert_eq!(
            n.gone(gone.as_str()).as_deref(),
            Some("AMD GPU 1002:13C0 (not present)")
        );
        assert_eq!(
            n.gone_title(gone.as_str()).as_deref(),
            Some("AMD GPU 1002:13C0")
        );
        assert_eq!(n.last_known_name(gone.as_str()), None);
        let listed =
            EntityKey::gpu(r"PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_00\0").expect("gpu");
        assert_eq!(n.gone(listed.as_str()), None);
        let unnamed = DeviceNames::from_items([("gpu.0.device", "1002:13C0")]);
        assert_eq!(unnamed.gone(gone.as_str()), None);
        let other = EntityKey::gpu(r"PCI\VEN_1234&DEV_ABCD&SUBSYS_00000000&REV_00\0").expect("gpu");
        assert_eq!(
            n.gone(other.as_str()).as_deref(),
            Some("GPU 1234:ABCD (not present)")
        );
        assert_eq!(
            DeviceNames::from_items([("disk.0.model", "X")]).gone(gone.as_str()),
            None
        );
        assert_eq!(n.gone("cpu/pkg0"), None);
    }

    /// Item 309 (review minor 7): the AMD GPUs are counted only when every listed GPU has its ids; a GPU without
    /// them may be one, so the count is unknown, as without a snapshot.
    #[test]
    fn gpus_of_a_vendor_are_counted_only_when_every_gpu_has_its_ids() {
        let n =
            DeviceNames::from_items([("gpu.0.device", "1002:7550"), ("gpu.1.device", "10de:2684")]);
        assert_eq!(n.gpu_count_of_vendor("1002"), Some(1));
        let n = DeviceNames::from_items([("gpu.0.device", "1002:7550"), ("gpu.1.name", "Radeon")]);
        assert_eq!(n.gpu_count_of_vendor("1002"), None);
        assert_eq!(DeviceNames::default().gpu_count_of_vendor("1002"), None);
    }

    /// LE-11 (DEC-173): with the last-known names the service sends (`gone.*`), a gone GPU is named by its model and
    /// a gone adapter by its alias; the mark is left to the surfaces that do not say the device is gone. A `gone.*`
    /// entry for a device the snapshot lists is not used, and `gone.*` never adds a listed device.
    #[test]
    fn a_gone_device_is_named_by_its_last_known_name() {
        let igpu = EntityKey::gpu(r"PCI\VEN_1002&DEV_13C0&SUBSYS_00000000&REV_00\0").expect("gpu");
        let dgpu = EntityKey::gpu(r"PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_00\0").expect("gpu");
        let usb = "net/{0000000a-0000-0000-0000-000000000000}";
        let n = DeviceNames::from_items([
            ("gpu.0.device", "1002:7550"),
            ("gpu.0.name", "AMD Radeon RX 9070"),
            ("net.0.entity", "net/{0000000b-0000-0000-0000-000000000000}"),
            ("net.0.alias", "Wi-Fi"),
            ("gone.gpu.0.device", "1002:13C0"),
            ("gone.gpu.0.name", "AMD Radeon(TM) 780M Graphics"),
            ("gone.gpu.0.kind", "integrated"),
            ("gone.gpu.1.device", "1002:7550"),
            ("gone.gpu.1.name", "Old name"),
            (
                "gone.net.0.entity",
                "NET/{0000000A-0000-0000-0000-000000000000}",
            ),
            ("gone.net.0.alias", "USB Ethernet"),
        ]);
        let named = |key: &str| {
            (
                n.gone(key),
                n.gone_title(key),
                n.last_known_name(key),
                n.entity(key),
            )
        };
        let some = |s: &str| Some(s.to_owned());
        assert_eq!(
            named(igpu.as_str()),
            (
                some("AMD Radeon 780M Graphics (integrated, not present)"),
                some("AMD Radeon(TM) 780M Graphics"),
                some("AMD Radeon 780M Graphics (integrated)"),
                some("AMD Radeon 780M Graphics (integrated)"),
            )
        );
        assert_eq!(
            named(usb),
            (
                some("USB Ethernet (not present)"),
                some("USB Ethernet"),
                some("USB Ethernet"),
                some("USB Ethernet"),
            )
        );
        // A limiter share of an earlier time names the GPU by its model too.
        assert_eq!(
            n.of_share(perfy_analyze::score::ResourceKind::Gpu, "1002:13c0")
                .as_deref(),
            Some("AMD Radeon 780M Graphics (integrated)")
        );
        assert_eq!(
            named(dgpu.as_str()),
            (None, None, None, some("AMD Radeon RX 9070"))
        );
        assert_eq!(
            n.gpus.len() + n.nets.len(),
            2,
            "gone.* adds no listed device"
        );
    }

    /// Absurd last-known names: escaped, cut to [`MAX_NAME`], and an empty one gives the PCI-id fallback.
    #[test]
    fn last_known_names_are_escaped_and_bounded() {
        let gone = EntityKey::gpu(r"PCI\VEN_10DE&DEV_2684&SUBSYS_00000000&REV_00\0").expect("gpu");
        let huge = "N".repeat(5000);
        let n = DeviceNames::from_items([
            ("gpu.0.device", "1002:7550"),
            ("gone.gpu.0.device", "10de:2684"),
            ("gone.gpu.0.name", huge.as_str()),
        ]);
        let title = n.gone_title(gone.as_str()).expect("a title");
        assert!(title.len() <= MAX_NAME, "{}", title.len());
        let markup = DeviceNames::from_items([
            ("gpu.0.device", "1002:7550"),
            ("gone.gpu.0.device", "10DE:2684"),
            ("gone.gpu.0.name", "<b>GPU</b>\u{202e}\u{7}"),
        ]);
        assert_eq!(
            markup.gone_title(gone.as_str()).as_deref(),
            Some("<b>GPU</b>\\u{202e}\\u{7}")
        );
        let empty = DeviceNames::from_items([
            ("gpu.0.device", "1002:7550"),
            ("gone.gpu.0.device", "10DE:2684"),
            ("gone.gpu.0.name", "   "),
        ]);
        assert_eq!(
            empty.gone(gone.as_str()).as_deref(),
            Some("NVIDIA GPU 10DE:2684 (not present)")
        );
    }

    /// A drive's entity key holds its escaped model and its serial number (synthetic here).
    fn drive(model: &str) -> EntityKey {
        EntityKey::disk(model, "S3R1AL-T35T-0001").expect("disk")
    }

    /// BC-2952 (item 302): a device is listed while the inventory lists it, a GPU by its PCI ids, a drive by its model,
    /// an adapter by its key; an inventory without devices of a kind, or no inventory, leaves every device of that
    /// kind in; the CPU and memory are always in.
    #[test]
    fn a_device_is_listed_by_the_inventory_or_left_in_without_one() {
        let n = names();
        let gpu = |id: &str| {
            EntityKey::gpu(&format!(r"PCI\VEN_{id}&SUBSYS_00000000&REV_C0\4&1")).expect("gpu")
        };
        assert!(n.lists_device(drive("WDC WD80EAZZ-00BKLB0").as_str()));
        assert!(!n.lists_device(drive("CBM Flash Disk").as_str()));
        assert!(n.lists_device(gpu("1002&DEV_7550").as_str()));
        assert!(!n.lists_device(gpu("10DE&DEV_2684").as_str()));
        assert!(n.lists_device("net/{65616a6e-0000-0000-0000-000000000000}"));
        assert!(!n.lists_device("net/{0000000a-0000-0000-0000-000000000000}"));
        assert!(n.lists_device("cpu/pkg0") && n.lists_device("mem"));
        let none = DeviceNames::default();
        assert!(none.lists_device(drive("CBM Flash Disk").as_str()));
        assert!(none.lists_device(gpu("10DE&DEV_2684").as_str()));
        let gpus_only = DeviceNames::from_items([("gpu.0.device", "1002:7550")]);
        assert!(gpus_only.lists_device(drive("CBM Flash Disk").as_str()));
        assert!(gpus_only.lists_device("net/{0000000a-0000-0000-0000-000000000000}"));
        assert!(!gpus_only.lists_device(gpu("10DE&DEV_2684").as_str()));
    }

    /// BC-2952 (item 302): a drive whose ids hold a double space is found by its model, which its entity key holds
    /// with the run collapsed (`escape_part`) while `disk.N.model` keeps it: it is listed, named, classed and ranked.
    /// It was taken as absent, so it had no row, no place in the fold and no score lane.
    #[test]
    fn a_drive_is_found_whatever_the_whitespace_runs_of_its_model() {
        let n = DeviceNames::from_items([
            ("disk.0.model", "Generic  Flash Disk"),
            ("disk.0.class", "ssd"),
            ("disk.0.volumes", "F:"),
            ("disk.0.system", "yes"),
            ("disk.1.model", "Other Disk"),
        ]);
        let key = drive("Generic  Flash Disk");
        assert!(key.as_str().contains("Generic%20Flash%20Disk/"), "{key:?}");
        assert!(n.lists_device(key.as_str()));
        assert_eq!(
            n.entity(key.as_str()).as_deref(),
            Some("F: Generic Flash Disk (SSD)")
        );
        assert_eq!(n.disk_class_of(key.as_str()), Some("ssd"));
        assert!(n.is_solid_state_disk(key.as_str()));
        assert_eq!(n.disk_label(key.as_str()).as_deref(), Some("Disk F: (SSD)"));
        assert_eq!(n.disk_rank(key.as_str()), (false, "F:".to_owned()));
        // A code of the collector carries the model as its key does.
        assert_eq!(
            n.disk_by_model("Generic Flash Disk").as_deref(),
            Some("F: Generic Flash Disk (SSD)")
        );
        assert!(!n.lists_device(drive("Generic Flash").as_str()));
    }

    /// BC-2999 (item 302): a resource's device as the Limited-by lane names it; a drive the inventory does not list
    /// by the model its key holds, unescaped and escaped for display, never by its key or serial number ("CBM%20Flash
    /// %20Disk/<serial>"); a GPU known by its PCI ids only, an adapter without an alias and a resource that is no
    /// device by nothing.
    #[test]
    fn a_resources_device_is_named_without_its_key() {
        use perfy_analyze::score::ResourceKind as K;
        let n = DeviceNames::from_items([
            ("gpu.0.device", "1002:7550"),
            ("gpu.0.name", "AMD Radeon RX 9070"),
            ("disk.0.model", "ST8000DM004-2CX188"),
            ("disk.0.class", "hdd"),
            ("disk.0.volumes", "D:"),
            ("net.0.entity", "net/{65616a6e-0000-0000-0000-000000000000}"),
            ("net.0.alias", "Wi-Fi"),
        ]);
        let gpu = EntityKey::gpu(r"PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_C0\4&1").expect("gpu");
        let other =
            EntityKey::gpu(r"PCI\VEN_10DE&DEV_2684&SUBSYS_00000000&REV_A1\4&1").expect("gpu");
        let usb = drive("CBM Flash Disk");
        assert!(usb.as_str().contains("%20"), "{usb:?}");
        let device = |kind, key: &EntityKey| n.resource_device(kind, key.as_str());
        assert_eq!(
            device(K::Disk, &drive("ST8000DM004-2CX188")).as_deref(),
            Some("D: ST8000DM004-2CX188 (HDD)")
        );
        assert_eq!(device(K::Disk, &usb).as_deref(), Some("CBM Flash Disk"));
        assert_eq!(
            device(K::Disk, &drive("Odd\u{202e}Disk")).as_deref(),
            Some("Odd\\u{202e}Disk")
        );
        assert_eq!(device(K::Gpu, &gpu).as_deref(), Some("AMD Radeon RX 9070"));
        assert_eq!(device(K::Vram, &gpu).as_deref(), Some("AMD Radeon RX 9070"));
        assert_eq!(device(K::Gpu, &other), None);
        assert_eq!(
            n.resource_device(K::Net, "net/{65616a6e-0000-0000-0000-000000000000}")
                .as_deref(),
            Some("Wi-Fi")
        );
        assert_eq!(
            n.resource_device(K::Net, "net/{0000000a-0000-0000-0000-000000000000}"),
            None
        );
        assert_eq!(n.resource_device(K::CpuAll, "cpu/pkg0"), None);
        assert_eq!(device(K::Gpu, &usb), None, "a key of another kind");
        assert_eq!(
            n.disk_label(drive("ST8000DM004-2CX188").as_str())
                .as_deref(),
            Some("Disk D: (HDD)")
        );
        assert_eq!(n.disk_label(usb.as_str()), None);
    }

    /// BC-3041 (item 307): two drives of one model differ by their serial numbers only, which the window never shows
    /// (DEC-218): each is numbered by its place among the catalogue's drives of that model, in every name, without
    /// letters, which the inventory gives per model and cannot attribute; both read "C: Twin SSD (NVMe)", the first
    /// one's letters. A drive alone of its model keeps its letters; a code of the model (both drives at once) reads
    /// the model and medium without letters.
    #[test]
    fn two_drives_of_one_model_are_numbered_without_letters() {
        use perfy_analyze::score::ResourceKind as K;
        let twin = |serial: &str| {
            EntityKey::disk("Twin SSD", serial)
                .expect("disk")
                .as_str()
                .to_owned()
        };
        let (a, b) = (twin("S3R1AL-0001"), twin("S3R1AL-0002"));
        let other = drive("WD_BLACK SN850X 4000GB").as_str().to_owned();
        let catalogue = vec![
            b.clone(),
            other.clone(),
            a.clone(),
            b.clone(),
            "net/{x}".to_owned(),
        ];
        let inventory = DeviceNames::from_items([
            ("disk.0.model", "Twin SSD"),
            ("disk.0.class", "nvme"),
            ("disk.0.volumes", "C:"),
            ("disk.0.system", "yes"),
            ("disk.1.model", "Twin SSD"),
            ("disk.1.class", "nvme"),
            ("disk.1.volumes", "D:"),
            ("disk.2.model", "WD_BLACK SN850X 4000GB"),
            ("disk.2.class", "nvme"),
            ("disk.2.volumes", "E:"),
        ]);
        let numbers = drive_numbers(&catalogue, &inventory, |_| false);
        assert_eq!(
            numbers,
            [(b.clone(), 1), (a.clone(), 2)].into_iter().collect(),
            "the twins, by their places; the drive alone of its model and the adapter have none"
        );
        let n = inventory.with_drive_numbers(numbers);
        let some = |s: &str| Some(s.to_owned());
        assert_eq!(n.entity(&b), some("Twin SSD #1 (NVMe)"));
        assert_eq!(n.entity(&a), some("Twin SSD #2 (NVMe)"));
        assert_eq!(n.resource_device(K::Disk, &a), some("Twin SSD #2 (NVMe)"));
        assert_eq!(n.entity_short(&a, K::Disk), some("Disk Twin SSD #2 (NVMe)"));
        assert_eq!(n.disk_label(&a), None);
        assert_eq!(n.of_share(K::Disk, "Twin SSD"), some("Twin SSD (NVMe)"));
        assert_eq!(n.disk_short("Twin SSD"), some("Disk (NVMe)"));
        // The drive alone of its model keeps its letters.
        assert_eq!(n.entity(&other), some("E: WD_BLACK SN850X 4000GB (NVMe)"));
        assert_eq!(n.disk_label(&other), some("Disk E: (NVMe)"));
        // Without a catalogue, nothing is numbered and no letters are given to either.
        let bare = DeviceNames::from_items([
            ("disk.0.model", "Twin SSD"),
            ("disk.0.volumes", "C:"),
            ("disk.1.model", "Twin SSD"),
            ("disk.1.volumes", "D:"),
        ]);
        assert_eq!(bare.entity(&a), some("Twin SSD"));
        assert_eq!(bare.disk_label(&a), None);
    }

    /// BC-3041 (item 307, review M1): while the inventory lists a single disk of a model the catalogue holds under
    /// two keys, the key still collected is that disk, by its name and letters, and the other key, a past one (a
    /// drive keyed otherwise once, one unplugged since), is numbered; every name reads so. When the collected key
    /// cannot be told (both or neither are collected), both are numbered, without letters. The first fix gave both
    /// keys the letters in the limiter line and Explain while Now and Measurements numbered them.
    #[test]
    fn the_collected_key_of_a_single_listed_drive_keeps_its_letters() {
        use perfy_analyze::score::ResourceKind as K;
        let key = |serial: &str| {
            EntityKey::disk("Twin SSD", serial)
                .expect("disk")
                .as_str()
                .to_owned()
        };
        let (old, now) = (key("OLD-0001"), key("NEW-0002"));
        let catalogue = vec![old.clone(), now.clone()];
        let inventory = DeviceNames::from_items([
            ("disk.0.model", "Twin SSD"),
            ("disk.0.class", "hdd"),
            ("disk.0.volumes", "D:"),
        ]);
        let some = |s: &str| Some(s.to_owned());
        let numbers = drive_numbers(&catalogue, &inventory, |k| k == old);
        assert_eq!(numbers, [(old.clone(), 1)].into_iter().collect());
        let n = inventory.clone().with_drive_numbers(numbers);
        assert_eq!(n.entity(&now), some("D: Twin SSD (HDD)"));
        assert_eq!(n.entity_short(&now, K::Disk), some("Disk D: (HDD)"));
        assert_eq!(n.disk_label(&now), some("Disk D: (HDD)"));
        assert_eq!(n.entity(&old), some("Twin SSD #1 (HDD)"));
        assert_eq!(n.resource_device(K::Disk, &old), some("Twin SSD #1 (HDD)"));
        assert_eq!(n.disk_label(&old), None);
        for unknown in [
            drive_numbers(&catalogue, &inventory, |_| false),
            drive_numbers(&catalogue, &inventory, |_| true),
        ] {
            assert_eq!(unknown.len(), 2, "both numbered: {unknown:?}");
            let n = inventory.clone().with_drive_numbers(unknown);
            assert_eq!(n.entity(&now), some("Twin SSD #2 (HDD)"));
            assert_eq!(
                n.entity_short(&old, K::Disk),
                some("Disk Twin SSD #1 (HDD)")
            );
        }
    }

    /// BC-3041 (review m5): the numbers of a catalogue at its largest (16 384 series, every one a drive of one model)
    /// come in one pass, and each name is a lookup; a lookup scanned the catalogue (16 384 x 16 384 comparisons per
    /// name), which held the window. More drives of the model than [`PRESENCE_MAX`]: their presence is not asked.
    #[test]
    fn a_catalogue_of_many_drives_of_one_model_is_numbered_at_once() {
        let started = std::time::Instant::now();
        let keys: Vec<String> = (0..16_384)
            .map(|i| {
                EntityKey::disk("Twin  SSD", &format!("S{i:05}"))
                    .expect("disk")
                    .as_str()
                    .to_owned()
            })
            .collect();
        let inventory = DeviceNames::from_items([("disk.0.model", "Twin SSD")]);
        let numbers = drive_numbers(&keys, &inventory, |_| panic!("presence not asked"));
        assert_eq!(numbers.len(), keys.len());
        let n = inventory.with_drive_numbers(numbers);
        for (i, key) in keys.iter().enumerate() {
            let name = n.entity(key).expect("a name");
            assert!(name.ends_with(&format!(" #{}", i + 1)), "{name}");
        }
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(5), "{took:?}");
    }

    /// BC-3041 (item 307): the live limiter line names an adapter without an alias by its place among the catalogue's
    /// adapters, as every other list does; it read "Network", one word for two adapters.
    #[test]
    fn the_limiter_line_numbers_an_adapter_without_an_alias() {
        use perfy_analyze::score::ResourceKind as K;
        let (wifi, unnamed) = (
            "net/{0000000a-0000-0000-0000-000000000000}",
            "net/{0000000b-0000-0000-0000-000000000000}",
        );
        let n = DeviceNames::from_items([("net.0.entity", wifi), ("net.0.alias", "Wi-Fi")])
            .with_adapters(vec![unnamed.to_owned(), wifi.to_owned()]);
        assert_eq!(
            n.entity_short(unnamed, K::Net).as_deref(),
            Some("Network adapter 1")
        );
        assert_eq!(
            n.entity_short(wifi, K::Net).as_deref(),
            Some("Network Wi-Fi")
        );
        assert_eq!(
            n.entity_short("net/{0000000c-0000-0000-0000-000000000000}", K::Net),
            None,
            "an adapter the catalogue does not hold"
        );
    }
}
