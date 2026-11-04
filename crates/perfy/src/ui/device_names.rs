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

use crate::ui::cpu_view::CpuFacts;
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
    /// The CPU facts of the same snapshot ([`DeviceNames::cpu`]).
    cpu: CpuFacts,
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

/// The model of a disk entity key (`disk/<model>/<serial>`).
fn disk_model_of(entity: &str) -> Option<String> {
    let mut parts = entity.strip_prefix("disk/")?.split('/');
    unescape_part(parts.next()?)
}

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
            let Some((family, n, field)) = split_key(key) else {
                continue;
            };
            let value = Some(sanitize::text(value.trim(), MAX_NAME)).filter(|v| !v.is_empty());
            match family {
                "gpu" => {
                    if let Some(g) = slot(&mut names.gpus, n) {
                        match field {
                            "device" => g.device = value.map(|v| v.to_ascii_uppercase()),
                            "name" => g.name = value,
                            "kind" => g.kind = value,
                            _ => {}
                        }
                    }
                }
                "disk" => {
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
                    if let Some(i) = slot(&mut names.nets, n) {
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

    /// The name of a disk by its model: "C: D: <model> (NVMe)" with the drive letters when the inventory lists
    /// them, else "<model> (HDD)"; the model alone for an unknown medium. `None` when no disk has this model.
    pub fn disk_by_model(&self, model: &str) -> Option<String> {
        let model = model.trim();
        let d = self
            .disks
            .iter()
            .find(|d| d.model.as_deref() == Some(model))?;
        let mut name = String::new();
        if let Some(v) = &d.volumes {
            name.push_str(v);
            name.push(' ');
        }
        name.push_str(model);
        if let Some(c) = d.class.as_deref().and_then(disk_class) {
            name.push_str(&format!(" ({c})"));
        }
        Some(name)
    }

    /// The short name of a disk by its model for the limiter line (DEC-128): "Disk D: (HDD)", the letters and the
    /// medium without the model; `None` when no disk has this model.
    pub fn disk_short(&self, model: &str) -> Option<String> {
        let model = model.trim();
        let d = self
            .disks
            .iter()
            .find(|d| d.model.as_deref() == Some(model))?;
        let mut name = "Disk".to_owned();
        if let Some(v) = &d.volumes {
            name.push(' ');
            name.push_str(v);
        }
        if let Some(c) = d.class.as_deref().and_then(disk_class) {
            name.push_str(&format!(" ({c})"));
        }
        Some(name)
    }

    /// The name of the limiting device in the limiter line: a GPU as [`DeviceNames::entity`] with its resource
    /// ("GPU AMD Radeon RX 9070"), a disk by letter and medium ("Disk D: (HDD)"), an adapter by its alias with
    /// "Network"; `None` for other entities and unnamed devices.
    pub fn entity_short(
        &self,
        key: &str,
        kind: perfy_analyze::score::ResourceKind,
    ) -> Option<String> {
        use perfy_analyze::score::ResourceKind;
        match key.split('/').next()? {
            "disk" => self.disk_short(&disk_model_of(key)?),
            "gpu" => {
                let name = self.entity(key)?;
                Some(match kind {
                    ResourceKind::Vram => format!("VRAM {name}"),
                    _ => format!("GPU {name}"),
                })
            }
            "net" => self.entity(key).map(|n| format!("Network {n}")),
            _ => None,
        }
    }

    /// Where the disk `entity` (`disk/<model>/<serial>`) comes in a list of drives (LUI-51, LUI-17): the system
    /// drive first, then by its first drive letter; drives without letters, and disks the inventory does not list,
    /// after them (the caller keeps their order).
    pub fn disk_rank(&self, entity: &str) -> (bool, String) {
        let model = disk_model_of(entity);
        let d = self
            .disks
            .iter()
            .find(|d| d.model.is_some() && d.model == model);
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

    /// The name of an entity key: a GPU (`gpu/...`), a disk (`disk/<model>/<serial>`) or a network adapter
    /// (`net/{guid}`); `None` for other entities and devices the inventory does not name.
    pub fn entity(&self, key: &str) -> Option<String> {
        match key.split('/').next()? {
            "gpu" => self.gpu_by_pci(&gpu_pci_id(key)?),
            "disk" => self.disk_by_model(&disk_model_of(key)?),
            "net" => self.net_by_entity(key),
            _ => None,
        }
    }

    /// The name of the device a share or limiter code names after its resource code: a PCI id (`1002:7550`) for a
    /// GPU or VRAM share, a model for a disk share (`ResourceKind` is the caller's).
    pub fn of_share(&self, kind: perfy_analyze::score::ResourceKind, rest: &str) -> Option<String> {
        use perfy_analyze::score::ResourceKind;
        match kind {
            ResourceKind::Gpu | ResourceKind::Vram => self.gpu_by_pci(rest),
            ResourceKind::Disk => self.disk_by_model(rest),
            _ => None,
        }
    }

    /// Whether the inventory named no device at all.
    pub fn is_empty(&self) -> bool {
        self.gpus.is_empty() && self.disks.is_empty() && self.nets.is_empty()
    }

    /// The name of a GPU entity key (`gpu/...`) whose PCI id the inventory does not list while it lists GPUs: a card
    /// removed or an integrated GPU turned off, whose series the catalogue keeps (LE-11): "AMD GPU 1002:13C0 (not
    /// present)", by its PCI vendor where Perfy knows it. `None` for a listed GPU, another entity, or an inventory
    /// without GPU ids. The model's name would need the last snapshot that listed it, which the window does not hold.
    pub fn gone_gpu(&self, key: &str) -> Option<String> {
        let pci = gpu_pci_id(key)?;
        let listed: Vec<String> = self
            .gpus
            .iter()
            .filter_map(|g| g.device.as_deref())
            .map(|d| d.trim().to_ascii_uppercase())
            .collect();
        if listed.is_empty() || listed.contains(&pci) {
            return None;
        }
        let vendor = match pci.split(':').next() {
            Some("1002") => "AMD ",
            Some("10DE") => "NVIDIA ",
            Some("8086") => "Intel ",
            _ => "",
        };
        Some(format!("{vendor}GPU {pci} (not present)"))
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
    /// is named as not present, by its PCI vendor and ids; it read "GPU 1002:13C0". A listed GPU, even unnamed, and an
    /// inventory without GPU ids give nothing.
    #[test]
    fn a_gpu_the_inventory_no_longer_lists_is_named_as_not_present() {
        let gone = EntityKey::gpu(r"PCI\VEN_1002&DEV_13C0&SUBSYS_00000000&REV_00\0").expect("gpu");
        let n = DeviceNames::from_items([
            ("gpu.0.device", "1002:7550"),
            ("gpu.0.name", "AMD Radeon RX 9070"),
        ]);
        assert_eq!(
            n.gone_gpu(gone.as_str()).as_deref(),
            Some("AMD GPU 1002:13C0 (not present)")
        );
        let listed =
            EntityKey::gpu(r"PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_00\0").expect("gpu");
        assert_eq!(n.gone_gpu(listed.as_str()), None);
        let unnamed = DeviceNames::from_items([("gpu.0.device", "1002:13C0")]);
        assert_eq!(unnamed.gone_gpu(gone.as_str()), None);
        let other = EntityKey::gpu(r"PCI\VEN_1234&DEV_ABCD&SUBSYS_00000000&REV_00\0").expect("gpu");
        assert_eq!(
            n.gone_gpu(other.as_str()).as_deref(),
            Some("GPU 1234:ABCD (not present)")
        );
        assert_eq!(
            DeviceNames::from_items([("disk.0.model", "X")]).gone_gpu(gone.as_str()),
            None
        );
        assert_eq!(n.gone_gpu("cpu/pkg0"), None);
    }
}
