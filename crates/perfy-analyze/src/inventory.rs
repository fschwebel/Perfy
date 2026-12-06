//! Machine facts and configuration the classifier reads besides the per-second signals.
//!
//! [`Inventory`] holds hardware facts (from the collector's inventory) and the learned values the classifier
//! compares against (learned caps and percentiles are maintained by the caller, so `classify()` stays a pure
//! function of its inputs). [`ClassifierConfig`] holds the admin-only `[analytics]` settings (§4, §14 item 3).

use crate::advice::cpus::CpuVendor;
use crate::workload::Workload;

/// Hardware facts and learned reference values.
#[derive(Debug, Clone, PartialEq)]
pub struct Inventory {
    /// Logical processors visible to Windows.
    pub logical_processors: u32,
    /// CCDs in [`crate::signals::CpuSignals::ccd_busy`] order.
    pub ccds: Vec<CcdInfo>,
    /// Visible RAM, bytes.
    pub ram_bytes: u64,
    /// Adapters kept by the D3DKMT type filter, indexed by `GpuSignals::adapter`.
    pub gpus: Vec<GpuInfo>,
    /// Physical disks, indexed by `DiskSignals::disk`.
    pub disks: Vec<DiskInfo>,
    /// Network interfaces, indexed by `NetSignals::interface`.
    pub nets: Vec<NetInfo>,
    /// The inventory's displays by index (`display.<n>`, 0 the primary display): each one's EDID preferred timing and
    /// VRR support, `None` when unknown (`crate::mapper::MachineFacts::displays`). The CAPPED tests read
    /// [`Inventory::display_of`], which takes the display of the foreground window in the second (item 482) and the rate
    /// Windows ran it at when the agent gave one (RD-08, item 408).
    pub displays: Vec<Option<DisplayInfo>>,
    /// CPU facts (cpu-support.md §6.1). No constant power prior: a 200 W prior made every other CPU's power tags
    /// wrong (CS-F01); `probable_power_limit` takes a measured limit or the in-episode plateau.
    pub cpu: CpuFacts,
}

/// CPU facts of the inventory snapshot that the classifier reads.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CpuFacts {
    /// From `cpu.vendor`, else the vendor `cpu.name` names; `None` when neither tells.
    pub vendor: Option<CpuVendor>,
    /// TjMax of the model from the CPU facts table (`advice::cpus`, cpu-support.md §7.5; unverified values), °C.
    pub tjmax_c: Option<f64>,
}

/// What a core group (`cpu/pkgP/ccdC`) is: the `cpu.pkgP.ccdC.kind` fact (cpu-support.md §5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupKind {
    /// One die of several (an AMD CCD).
    Ccd,
    /// The only group of its package.
    Cores,
    /// The highest EfficiencyClass of a hybrid part (Intel P-cores).
    PCores,
    /// Lower-class cores sharing one L2 (an Intel E-core cluster).
    ECluster,
}

impl GroupKind {
    /// The kind of a fact value; `None` for any other text.
    pub fn parse(fact: &str) -> Option<GroupKind> {
        Some(match fact {
            "ccd" => GroupKind::Ccd,
            "cores" => GroupKind::Cores,
            "p_cores" => GroupKind::PCores,
            "e_cluster" => GroupKind::ECluster,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CcdInfo {
    /// True for the CCD with 3D V-Cache: the one with the strictly largest L3 ([`vcache_ccd`]; CCD0 = LP 0-15 on
    /// the development machine). No CCD has it on a part with one CCD, with symmetric L3s or without L3 facts.
    pub vcache: bool,
    /// The group's kind fact; `None` in snapshots written before the facts existed ([`CcdInfo::kind_or_default`]).
    pub kind: Option<GroupKind>,
    /// The group's EfficiencyClass fact (higher is faster); `None` without the fact.
    pub efficiency_class: Option<u8>,
    /// The group's logical processors in the series layout.
    pub lps: u32,
}

impl CcdInfo {
    /// The kind, with the reading of cpu-support.md §5.2 for snapshots without it: `ccd` on AMD, `cores` otherwise.
    pub fn kind_or_default(&self, vendor: Option<CpuVendor>) -> GroupKind {
        self.kind.unwrap_or(if vendor == Some(CpuVendor::Amd) {
            GroupKind::Ccd
        } else {
            GroupKind::Cores
        })
    }
}

/// The V-Cache CCD (X3D-PLACEMENT): the index of the CCD whose L3 is strictly larger than every other CCD's, when
/// there are at least two CCDs and every one has a known size; `None` for one CCD, symmetric L3s (a non-X3D part,
/// or a part with V-Cache on every CCD) or a missing size. Never assumed to be CCD0.
pub fn vcache_ccd(l3_bytes: &[Option<u64>]) -> Option<usize> {
    if l3_bytes.len() < 2 {
        return None;
    }
    let sizes: Vec<u64> = l3_bytes.iter().copied().collect::<Option<Vec<u64>>>()?;
    let (best, max) = sizes
        .iter()
        .enumerate()
        .max_by_key(|(_, s)| **s)
        .map(|(i, s)| (i, *s))?;
    let unique = sizes.iter().filter(|s| **s == max).count() == 1;
    unique.then_some(best)
}

/// The V-Cache CCD among the core groups of the inventory (PG-05, cpu-support.md §5.4): [`vcache_ccd`] over their L3
/// sizes, unless a group's kind fact says it is not a CCD. The groups of a part with two core types (`p_cores` and
/// `e_cluster`: an AMD part with Zen 4 and Zen 4c or Zen 5 and Zen 5c cores, whose CCXs differ in L3 without any
/// V-Cache, or an Intel hybrid part) and a single group of every core (`cores`) have none; groups without kind facts
/// (snapshots before them) keep the relative rule. `kinds` is in the order of `l3_bytes`.
pub fn vcache_group(l3_bytes: &[Option<u64>], kinds: &[Option<GroupKind>]) -> Option<usize> {
    if kinds.iter().any(|k| k.is_some_and(|k| k != GroupKind::Ccd)) {
        return None;
    }
    vcache_ccd(l3_bytes)
}

impl Inventory {
    /// The V-Cache CCD and the other CCDs, when one CCD carries the V-Cache (indexes of [`Inventory::ccds`]).
    pub fn vcache_split(&self) -> Option<(usize, Vec<usize>)> {
        let v = self.ccds.iter().position(|c| c.vcache)?;
        let others: Vec<usize> = (0..self.ccds.len()).filter(|&i| i != v).collect();
        (!others.is_empty()).then_some((v, others))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuKind {
    Discrete,
    Integrated,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GpuInfo {
    pub kind: GpuKind,
    /// D3DKMT dedicated segment size, bytes (not the registry `qwMemorySize`).
    pub dedicated_bytes: u64,
    /// Hardware-accelerated GPU scheduling enabled (`WDDM_2_7_CAPS`).
    pub hags: bool,
    /// Board power cap fallback, W: the prior of [`GPU_PRIORS`] for the GPU's PCI device id, 0 for an
    /// unknown model (no `power` tag from it). The measured cap of the second
    /// ([`crate::signals::GpuSignals::power_cap_w`], #79) takes precedence; nothing is learned.
    pub power_cap_w: f64,
    /// Hotspot limit fallback, °C: the prior of [`GPU_PRIORS`] for the GPU's PCI device id, `None` for an unknown
    /// model. The measured limit of the second ([`crate::signals::GpuSignals::hotspot_limit_c`]) takes precedence.
    pub hotspot_limit_c: Option<f64>,
}

/// One row of [`GPU_PRIORS`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GpuPrior {
    /// PCI `VVVV:DDDD`, upper-case hex.
    pub device: &'static str,
    pub power_cap_w: f64,
    pub hotspot_limit_c: f64,
}

/// Board power cap and hotspot limit priors by PCI device id (#79, GP-R2 option A), used only when the agent gives
/// no measured value (manual power tuning unsupported or failed, no agent, or stored seconds from before
/// `gpu.power.limit`). 1002:7550 is Navi 48, named "Radeon RX 9070/9070 XT/9070 GRE" in pci.ids, so one id covers
/// three models. The prior is the XT's: 304 W typical board power (AMD's specification, review note GP-02) and the
/// 110 °C hotspot range maximum measured on a Navi 48 card (capabilities.md §6; other boards unverified). On an
/// RX 9070 or GRE (220 W, AMD) board power stays below
/// 294.9 W, so the prior misses the tag there and never invents it; a partner XT with a higher stock limit is
/// tagged early until the measured cap is there. The measured values replace the prior wherever ADLX answers.
/// The power prior is the cap at the default power slider (0 %). While the measured cap is missing (no agent, the
/// seconds before its first read, after a failed tuning read until a good re-read, 60 s apart), a slider moved
/// from 0 % is judged against the default cap: at +10 % (334 W on the XT) a second between 294.9 and 324 W is
/// tagged though below .97 × the cap, at -30 % (212.5 W) a power-limited second (206-213 W) is not tagged
/// (N4-GPUCAP-01).
/// A model outside the table has no prior: no `power` or `thermal` tag from board power or hotspot alone.
pub const GPU_PRIORS: [GpuPrior; 1] = [GpuPrior {
    device: "1002:7550",
    power_cap_w: 304.0,
    hotspot_limit_c: 110.0,
}];

/// The prior of `device` (`VVVV:DDDD`, any case) in [`GPU_PRIORS`].
pub fn gpu_prior(device: &str) -> Option<&'static GpuPrior> {
    GPU_PRIORS
        .iter()
        .find(|p| p.device.eq_ignore_ascii_case(device))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskClass {
    Hdd,
    /// NVMe or other flash storage: latency and throughput based score.
    Nvme,
    /// Not known from the storage descriptors: scored with the HDD formula (busy and latency are generic PDH
    /// counters), and the device-class coverage weight is missing.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DiskInfo {
    pub class: DiskClass,
    /// Holds a pagefile (for `caused_by=MEM`).
    pub pagefile: bool,
    /// Datasheet sequential throughput, bytes/s.
    pub rated_bytes_per_s: Option<f64>,
    /// Learned 30-day P99.9 of 5-second throughput, bytes/s.
    pub observed_p999_bytes_per_s: Option<f64>,
}

impl DiskInfo {
    /// `C_obs` = max(30-day P99.9 of 5-second throughput, datasheet value) (§5.5).
    pub fn c_obs(&self) -> Option<f64> {
        match (self.observed_p999_bytes_per_s, self.rated_bytes_per_s) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
        .filter(|c| c.is_finite() && *c > 0.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetKind {
    Wifi,
    Ethernet,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NetInfo {
    pub kind: NetKind,
    /// Learned P99.9 throughput over 10 s, bit/s.
    pub learned_p999_bps: Option<f64>,
    /// 7-day median PHY rate, bit/s (`wifi_degraded`).
    pub phy_median_7d_bps: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayInfo {
    /// Hz: the EDID preferred timing in [`Inventory::displays`]; the rate Windows ran the display at in the
    /// [`DisplayInfo`] of [`Inventory::display_of`] when the second has one.
    pub refresh_hz: f64,
    /// The monitor advertises a VRR range (`display.<n>.vrr`).
    pub vrr: bool,
}

impl DisplayInfo {
    /// T = 1 / refresh, ms.
    pub fn period_ms(&self) -> f64 {
        1000.0 / self.refresh_hz
    }
}

impl Inventory {
    /// The first discrete adapter in entity order: the fallback of [`Inventory::render_gpu`] and of the model's
    /// adapter, and "the dGPU" of the rules that read a value summed over adapters (the per-process engine use).
    pub fn dgpu(&self) -> Option<usize> {
        self.gpus.iter().position(|g| g.kind == GpuKind::Discrete)
    }

    /// The discrete adapters, in index order.
    pub fn discrete_gpus(&self) -> impl Iterator<Item = usize> + '_ {
        self.gpus
            .iter()
            .enumerate()
            .filter(|(_, g)| g.kind == GpuKind::Discrete)
            .map(|(i, _)| i)
    }

    /// The display the CAPPED tests of a second read (analytics.md §7.2, RD-08, item 408): the refresh rate Windows
    /// ran the display of the foreground window at in that second ([`crate::signals::SessionSignals::refresh_hz`],
    /// `session.display.refresh`) when it has one, else the inventory's EDID preferred timing; the VRR flag is the
    /// inventory's (false without an inventory display). The preferred timing can say 60 Hz on a monitor Windows runs
    /// at 144 Hz (BC-3160), so a game held at 144 fps by vsync was not CAPPED; the other way round, a 72 fps frame time
    /// was taken for two refresh periods. `None` when neither gives a rate.
    ///
    /// Item 482 (BC-2640): the inventory's facts are those of the display that showed the foreground window in that
    /// second ([`crate::signals::SessionSignals::display`], `session.display.index`), so that the rate and the VRR
    /// flag of one second come from one display; `display.0`'s, the primary display's, only without an index, and none
    /// for an index the inventory does not list ([`Inventory::listed_display`]).
    pub fn display_of(&self, input: &crate::signals::SecondInput) -> Option<DisplayInfo> {
        let listed = self.listed_display(input.session.display);
        match input
            .session
            .refresh_hz
            .filter(|hz| perfy_model::metrics::REFRESH_RANGE.contains(*hz))
        {
            Some(refresh_hz) => Some(DisplayInfo {
                refresh_hz,
                vrr: listed.is_some_and(|d| d.vrr),
            }),
            None => listed,
        }
    }

    /// Item 482: the facts of display `index` of the inventory's list ([`Inventory::displays`]); of display 0, the
    /// primary display, when `index` is `None` (no agent, a failed read, seconds stored before the series). `None` when
    /// that display has no known preferred mode, and for an index the list does not reach (review R483-F1, BC-2640): a
    /// display connected since the snapshot was taken (the agent's facts reach the inventory at most every 10 minutes,
    /// SG3AR-F02) is not the primary one, and the GAME advice reads no display's facts for it either
    /// (`advice::workload_rules::ShownOn::Unidentified`). The index is the agent's report, external input.
    pub fn listed_display(&self, index: Option<u8>) -> Option<DisplayInfo> {
        match index {
            None => self.displays.first().copied().flatten(),
            Some(n) => self.displays.get(usize::from(n)).copied().flatten(),
        }
    }

    /// The GPU the second's game draws on (PG-06, analytics.md §4, §5.3): with two or more discrete adapters, the one
    /// on which the presenting process (the frame data's, else the foreground process) holds the most local memory
    /// (its `gpu.proc.*` memory, [`crate::signals::ProcessSample::gpu_on`]), else the one with the highest graphics
    /// and compute load ([`crate::signals::GpuSignals::load`], item 408, BC-3142: not the activity of every engine,
    /// so a card that only encodes or copies is not taken for the card the frames are drawn on), else
    /// [`Inventory::dgpu`]; ties go to the lower index. With one discrete adapter it is that one, without one `None`.
    /// PresentMon's GPU busy belongs to the adapter that draws the frames, not to the first one in entity order
    /// (`gpu/<PnP instance id>` sorts `VEN_1002` before `VEN_10DE`).
    pub fn render_gpu(&self, input: &crate::signals::SecondInput) -> Option<usize> {
        let discrete: Vec<usize> = self.discrete_gpus().collect();
        if discrete.len() < 2 {
            return self.dgpu();
        }
        let presenter = input
            .frames
            .as_ref()
            .map(|f| f.process)
            .or(input.session.foreground)
            .and_then(|k| input.process(k));
        if let Some(p) = presenter {
            let held = discrete
                .iter()
                .map(|&d| (p.gpu_on(d).local_bytes, d))
                .filter(|(b, _)| *b > 0)
                .max_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
            if let Some((_, d)) = held {
                return Some(d);
            }
        }
        discrete
            .iter()
            .filter_map(|&d| {
                input
                    .gpu(d)
                    .and_then(crate::signals::GpuSignals::load)
                    .filter(|b| b.is_finite())
                    .map(|b| (b, d))
            })
            .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)))
            .map(|(_, d)| d)
            .or_else(|| self.dgpu())
    }

    /// The reference desktop (dummy data): Ryzen 9 9950X3D (32 LPs, CCD0 with V-Cache), 64 GiB, RX 9070 with
    /// HAGS, an iGPU, C: NVMe with the pagefile, D: SMR HDD, Wi-Fi and Ethernet, 3840×2160 @ 60 Hz without VRR.
    /// Used by fixtures and examples.
    pub fn reference_machine() -> Inventory {
        Inventory {
            logical_processors: 32,
            ccds: [true, false]
                .map(|vcache| CcdInfo {
                    vcache,
                    kind: Some(GroupKind::Ccd),
                    efficiency_class: Some(0),
                    lps: 16,
                })
                .to_vec(),
            ram_bytes: 64 * 1024 * 1024 * 1024,
            gpus: vec![
                GpuInfo {
                    kind: GpuKind::Discrete,
                    dedicated_bytes: 16_974_905_344,
                    hags: true,
                    power_cap_w: 304.0,
                    hotspot_limit_c: Some(110.0),
                },
                GpuInfo {
                    kind: GpuKind::Integrated,
                    dedicated_bytes: 512 * 1024 * 1024,
                    hags: false,
                    power_cap_w: 15.0,
                    hotspot_limit_c: None,
                },
            ],
            disks: vec![
                DiskInfo {
                    class: DiskClass::Nvme,
                    pagefile: true,
                    rated_bytes_per_s: Some(7_300e6),
                    observed_p999_bytes_per_s: None,
                },
                DiskInfo {
                    class: DiskClass::Hdd,
                    pagefile: false,
                    rated_bytes_per_s: Some(190e6),
                    observed_p999_bytes_per_s: None,
                },
            ],
            nets: vec![
                NetInfo {
                    kind: NetKind::Wifi,
                    learned_p999_bps: None,
                    phy_median_7d_bps: None,
                },
                NetInfo {
                    kind: NetKind::Ethernet,
                    learned_p999_bps: None,
                    phy_median_7d_bps: None,
                },
            ],
            displays: vec![Some(DisplayInfo {
                refresh_hz: 60.0,
                vrr: false,
            })],
            cpu: CpuFacts {
                vendor: Some(CpuVendor::Amd),
                tjmax_c: Some(95.0),
            },
        }
    }
}

/// Admin-only `[analytics]` settings (read-only in the UI; `config.toml`, M8.15).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClassifierConfig {
    /// User app→workload map: image name (case-insensitive, `.exe` optional) to workload. A mapped process (and
    /// its descendants) counts for its workload's rule only: the seed lists and the automatic GAME rule no
    /// longer apply to it (analytics.md §4).
    pub app_map: Vec<(String, Workload)>,
    /// Images the user excluded (`never`): no workload rule counts them or their descendants, and they are
    /// never a PresentMon target, not even under Game Mode.
    pub never: Vec<String>,
    /// User WAN speed, bit/s (optional).
    pub wan_bps: Option<f64>,
}

/// What the user map says about an image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mapping {
    Workload(Workload),
    Never,
}

/// `name` names the image whose stem is `stem` (case-folded with [`perfy_model::config::fold_name`], without
/// `.exe`): case-insensitive beyond ASCII as Windows file names are (SG4-F18), `.exe` optional.
fn names(name: &str, stem: &str) -> bool {
    let folded = perfy_model::config::fold_name(name);
    let bare = match folded.strip_suffix(".exe") {
        Some(b) if !b.is_empty() => b,
        _ => folded.as_str(),
    };
    bare == stem
}

impl ClassifierConfig {
    /// The workload the user mapped this image to, if any.
    pub fn mapped(&self, image: &str) -> Option<Workload> {
        match self.mapping(image) {
            Some(Mapping::Workload(w)) => Some(w),
            _ => None,
        }
    }

    /// What the user map says about this image (`never` wins over a workload listed for the same image).
    pub fn mapping(&self, image: &str) -> Option<Mapping> {
        if self.app_map.is_empty() && self.never.is_empty() {
            return None;
        }
        let stem = perfy_model::config::fold_name(&crate::signals::image_stem(image));
        if self.never.iter().any(|name| names(name, &stem)) {
            return Some(Mapping::Never);
        }
        self.app_map
            .iter()
            .find(|(name, _)| names(name, &stem))
            .map(|(_, w)| Mapping::Workload(*w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c_obs_takes_the_larger_known_value() {
        let mut d = Inventory::reference_machine().disks[0];
        assert_eq!(d.c_obs(), Some(7_300e6));
        d.observed_p999_bytes_per_s = Some(15_000e6);
        assert_eq!(d.c_obs(), Some(15_000e6));
        d.rated_bytes_per_s = None;
        d.observed_p999_bytes_per_s = None;
        assert_eq!(d.c_obs(), None);
    }

    /// SG4-F18: Windows compares file names case-insensitively beyond ASCII, and so does the map (simple case
    /// folding), so a `never` entry for a non-ASCII name holds whatever the case of the running image.
    #[test]
    fn app_map_folds_case_beyond_ascii() {
        let cfg = ClassifierConfig {
            app_map: vec![("Ωmega.exe".into(), Workload::Game)],
            never: vec!["Äpfel.exe".into(), "ΣΟΦΙΑ".into()],
            wan_bps: None,
        };
        assert_eq!(cfg.mapping("äpfel.exe"), Some(Mapping::Never));
        assert_eq!(cfg.mapping("ÄPFEL.EXE"), Some(Mapping::Never));
        assert_eq!(cfg.mapping("σοφια.exe"), Some(Mapping::Never));
        assert_eq!(cfg.mapping("σοφιας"), None, "another name");
        assert_eq!(cfg.mapped("ωMEGA.exe"), Some(Workload::Game));
        assert_eq!(cfg.mapping("apfel.exe"), None, "no accent folding");
    }

    #[test]
    fn app_map_matches_image_names_case_insensitively() {
        let cfg = ClassifierConfig {
            app_map: vec![
                ("MyGame.exe".into(), Workload::Game),
                ("Tool".into(), Workload::Build),
                ("Both.exe".into(), Workload::Game),
            ],
            never: vec!["SECRET.EXE".into(), "both".into()],
            wan_bps: None,
        };
        assert_eq!(cfg.mapped("tool.EXE"), Some(Workload::Build));
        assert_eq!(cfg.mapped("toolbox.exe"), None);
        assert_eq!(cfg.mapping("secret"), Some(Mapping::Never));
        assert_eq!(cfg.mapping("Both.exe"), Some(Mapping::Never), "never wins");
        assert_eq!(cfg.mapping("my.exe.exe"), None);
        assert_eq!(cfg.mapped("mygame.EXE"), Some(Workload::Game));
        assert_eq!(cfg.mapped("mygame"), Some(Workload::Game));
        assert_eq!(cfg.mapped("other.exe"), None);
    }

    const MIB: u64 = 1 << 20;

    #[test]
    fn the_v_cache_ccd_is_the_one_with_the_strictly_largest_l3() {
        assert_eq!(vcache_ccd(&[Some(96 * MIB), Some(32 * MIB)]), Some(0));
        assert_eq!(
            vcache_ccd(&[Some(32 * MIB), Some(96 * MIB)]),
            Some(1),
            "not assumed to be CCD0"
        );
    }

    #[test]
    fn symmetric_single_or_unknown_l3s_name_no_v_cache_ccd() {
        assert_eq!(vcache_ccd(&[Some(32 * MIB), Some(32 * MIB)]), None);
        assert_eq!(vcache_ccd(&[Some(96 * MIB), Some(96 * MIB)]), None);
        assert_eq!(vcache_ccd(&[Some(96 * MIB)]), None, "one CCD (7800X3D)");
        assert_eq!(vcache_ccd(&[]), None);
        assert_eq!(vcache_ccd(&[Some(96 * MIB), None]), None);
    }

    #[test]
    fn the_reference_machine_splits_into_ccd0_and_ccd1() {
        let mut inv = Inventory::reference_machine();
        assert_eq!(inv.vcache_split(), Some((0, vec![1])));
        inv.ccds[0].vcache = false;
        assert_eq!(inv.vcache_split(), None);
    }

    /// cpu-support.md §5.2: a snapshot without `kind` reads as `ccd` on AMD and `cores` otherwise.
    #[test]
    fn a_missing_group_kind_reads_by_vendor() {
        let mut c = Inventory::reference_machine().ccds[0];
        assert_eq!(c.kind_or_default(None), GroupKind::Ccd);
        c.kind = None;
        assert_eq!(c.kind_or_default(Some(CpuVendor::Amd)), GroupKind::Ccd);
        assert_eq!(c.kind_or_default(Some(CpuVendor::Intel)), GroupKind::Cores);
        assert_eq!(c.kind_or_default(None), GroupKind::Cores);
        assert_eq!(GroupKind::parse("e_cluster"), Some(GroupKind::ECluster));
        assert_eq!(GroupKind::parse("CCD"), None);
    }

    #[test]
    fn the_dgpu_is_the_first_discrete_adapter() {
        let mut inv = Inventory::reference_machine();
        assert_eq!(inv.dgpu(), Some(0));
        inv.gpus.reverse();
        assert_eq!(inv.dgpu(), Some(1));
    }

    fn with_refresh(hz: Option<f64>) -> crate::signals::SecondInput {
        let mut i = crate::signals::SecondInput::empty(perfy_model::time::Timestamp::from_secs(0));
        i.session.refresh_hz = hz;
        i
    }

    /// RD-08 (item 408, BC-3160): the CAPPED tests read the rate Windows ran the display at in the second, with the
    /// inventory's VRR flag; the EDID preferred timing only without that rate.
    #[test]
    fn the_capped_display_is_the_running_rate_else_the_preferred_mode() {
        let mut inv = Inventory::reference_machine();
        let preferred = Some(DisplayInfo {
            refresh_hz: 60.0,
            vrr: true,
        });
        inv.displays = vec![preferred];
        assert_eq!(
            inv.display_of(&with_refresh(Some(143.98))),
            Some(DisplayInfo {
                refresh_hz: 143.98,
                vrr: true
            })
        );
        assert_eq!(inv.display_of(&with_refresh(None)), preferred);
        inv.displays = Vec::new();
        assert_eq!(
            inv.display_of(&with_refresh(Some(144.0))),
            Some(DisplayInfo {
                refresh_hz: 144.0,
                vrr: false
            }),
            "a running rate without an inventory display"
        );
        assert_eq!(inv.display_of(&with_refresh(None)), None);
    }

    /// AGENTS.md §15: a rate outside `REFRESH_RANGE` (absent, zero, negative, NaN, infinite, huge) is no rate, and the
    /// preferred mode is read instead.
    #[test]
    fn an_absurd_running_rate_falls_back_to_the_preferred_mode() {
        let inv = Inventory::reference_machine();
        for hz in [
            0.0,
            -144.0,
            0.5,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            4.3e9,
            f64::MAX,
        ] {
            assert_eq!(
                inv.display_of(&with_refresh(Some(hz))),
                inv.displays[0],
                "{hz}"
            );
        }
    }

    /// Item 482 (BC-2640): with two displays, the CAPPED tests of a second read the VRR flag and the preferred mode of
    /// the display that showed the foreground window in that second (`session.display.index`), not the primary
    /// display's; `display.0`'s without an index.
    #[test]
    fn the_capped_display_is_the_one_that_showed_the_window() {
        let mut inv = Inventory::reference_machine();
        let primary = DisplayInfo {
            refresh_hz: 60.0,
            vrr: false,
        };
        let second = DisplayInfo {
            refresh_hz: 144.0,
            vrr: true,
        };
        inv.displays = vec![Some(primary), Some(second)];
        let at = |inv: &Inventory, display: Option<u8>, hz: Option<f64>| {
            let mut i = with_refresh(hz);
            i.session.display = display;
            inv.display_of(&i)
        };
        let on = |display, hz| at(&inv, display, hz);
        assert_eq!(
            on(Some(1), Some(120.0)),
            Some(DisplayInfo {
                refresh_hz: 120.0,
                vrr: true
            }),
            "the running rate with the game's display's VRR flag"
        );
        assert_eq!(on(Some(1), None), Some(second), "its preferred mode");
        assert_eq!(on(Some(0), None), Some(primary));
        assert_eq!(on(None, None), Some(primary), "no index");
        assert_eq!(
            on(None, Some(120.0)),
            Some(DisplayInfo {
                refresh_hz: 120.0,
                vrr: false
            })
        );
        // A listed display without a preferred mode has none: not the primary display's (here with VRR).
        inv.displays = vec![Some(second), None];
        assert_eq!(at(&inv, Some(1), None), None);
        assert_eq!(
            at(&inv, Some(1), Some(75.0)).map(|d| d.vrr),
            Some(false),
            "no VRR flag of another display"
        );
    }

    /// R483-F1 (BC-2640): a second whose index the snapshot in effect does not list (a monitor connected since the
    /// snapshot, the agent's facts reaching the inventory up to 10 minutes later; or a garbage index) reads no
    /// display's facts: no preferred mode and no VRR flag, as the GAME advice reads none for it. Before, it read the
    /// primary display's (here 144 Hz with VRR).
    #[test]
    fn an_index_the_snapshot_does_not_list_reads_no_display() {
        let mut inv = Inventory::reference_machine();
        inv.displays = vec![Some(DisplayInfo {
            refresh_hz: 144.0,
            vrr: true,
        })];
        for index in [1, 2, 15, u8::MAX] {
            let mut i = with_refresh(None);
            i.session.display = Some(index);
            assert_eq!(inv.display_of(&i), None, "{index}: no preferred mode");
            i.session.refresh_hz = Some(60.0);
            assert_eq!(
                inv.display_of(&i),
                Some(DisplayInfo {
                    refresh_hz: 60.0,
                    vrr: false
                }),
                "{index}: the running rate without another display's VRR flag"
            );
        }
        inv.displays = Vec::new();
        let mut i = with_refresh(None);
        i.session.display = Some(0);
        assert_eq!(inv.display_of(&i), None, "an empty list");
    }

    /// BC-3142 (item 408): with two discrete cards and no memory of the presenting process, the card the frames are
    /// drawn on is the one with the graphics and compute load, not the one whose encoder is busiest.
    #[test]
    fn a_card_that_only_encodes_is_not_the_render_gpu() {
        let mut inv = Inventory::reference_machine();
        inv.gpus[1].kind = GpuKind::Discrete;
        let mut i = with_refresh(None);
        i.gpus = vec![
            crate::signals::GpuSignals {
                adapter: 0,
                util_3d: Some(0.01),
                util_compute: Some(0.0),
                util_video_codec: Some(0.9),
                // PDH's overall reading: the busiest engine of any class.
                util: Some(0.9),
                ..crate::signals::GpuSignals::default()
            },
            crate::signals::GpuSignals {
                adapter: 1,
                util_3d: Some(0.6),
                util_compute: Some(0.0),
                util_video_codec: Some(0.0),
                util: Some(0.6),
                ..crate::signals::GpuSignals::default()
            },
        ];
        assert_eq!(inv.render_gpu(&i), Some(1));
        // The load decides whatever the order: the drawing card first.
        i.gpus.reverse();
        for (n, g) in i.gpus.iter_mut().enumerate() {
            g.adapter = n;
        }
        assert_eq!(inv.render_gpu(&i), Some(0));
    }
}
