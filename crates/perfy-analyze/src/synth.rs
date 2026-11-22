//! Fixture replay (M6b): the stored series and process rows that stand for a [`SecondInput`] of the reference
//! machine ([`Inventory::reference_machine`]), so that a synthetic fixture trace can be fed to the online path as
//! frames and to the offline recompute through the [`crate::mapper::Mapper`].
//!
//! The encoding is the inverse of the mapper where the stored data can carry the signal (analytics.md §3.1);
//! signals without a catalogued series (throttle status, ...) are dropped (the GPU power and hotspot limits have
//! theirs since #79; the PresentMon frame
//! signals have their `frame.*` series since M8; the agent's session facts, board power and memory activity
//! theirs since DEC-100 item 5; the vendor library's overall GPU utilisation ADLX's `gpu.util` since REL-F05, beside
//! PDH's, which carries the overall value; per-process GPU memory the `gpu.proc.*` series of the two processes holding the
//! most of it on each adapter since AI.1, so a third holder is dropped). Game Mode is stored as the user's setting: an input with
//! Game Mode active is written as the setting on, which the mapper reads as "unknown", and only an input with
//! Game Mode off maps back to itself. Per-processor busy values are chosen so that `u`, `u_core` and the
//! busiest processor come out close to the input (a synthetic input need not be physically consistent, for
//! example `u > u_core`). Process rows are selected as the process provider does: the union of the top 8 by
//! CPU time, private bytes and I/O, the others folded into the "other" bucket.
//!
//! Other processors ([`Machine`], cpu-support.md §8.1): the same machine with the CPU groups, vendor and name of
//! another layout (the Ryzen 9 7950X, the hybrid i9-13900K), so that the CPU support fixtures F16-F21 go through
//! the store too. An Intel machine also stores the broker's IntelMSR series ([`crate::mapper::INTEL_READS`]). On a
//! group without SMT each logical processor is its own core and reads `u`.
//!
//! [`Inventory::reference_machine`]: crate::inventory::Inventory::reference_machine

use crate::signals::SecondInput;
use perfy_model::identity::{EntityKey, SeriesDesc, SeriesKey};
use perfy_model::inventory::Item;
use perfy_model::metrics::{self, EntityForm};
use perfy_model::process::{GPU_RANK_MIN, GpuUse, OtherBucket, ProcessRow, ProcessTick, TOP_N};
use std::collections::BTreeSet;
use std::sync::Arc;

/// Logical processors of the reference machine: 2 CCDs × 8 cores × 2 SMT threads.
pub const LOGICAL_PROCESSORS: u16 = 32;
/// Visible RAM of the reference machine.
pub const RAM_BYTES: f64 = 64.0 * 1024.0 * 1024.0 * 1024.0;

/// One CPU group of a fixture machine: a CCD, the P-cores or an E-core cluster (cpu-support.md §5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuGroup {
    pub cores: u16,
    /// Two logical processors per core.
    pub smt: bool,
    /// The `cpu.pkg0.ccdN.kind` fact.
    pub kind: &'static str,
    /// The `cpu.pkg0.ccdN.efficiency_class` fact.
    pub efficiency_class: u8,
    /// The `cpu.pkg0.ccdN.l3_bytes` fact; 0 writes none.
    pub l3_bytes: u64,
}

impl CpuGroup {
    fn lps(&self) -> u16 {
        if self.smt { self.cores * 2 } else { self.cores }
    }
}

/// The processor of a fixture machine; the GPUs, disks, interfaces and display are the reference machine's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    /// The `cpu.vendor` fact (`AuthenticAMD`, `GenuineIntel`).
    pub vendor: &'static str,
    /// The `cpu.name` fact.
    pub name: &'static str,
    pub groups: Vec<CpuGroup>,
}

impl Default for Machine {
    fn default() -> Machine {
        Machine::reference()
    }
}

impl Machine {
    /// The reference machine's 9950X3D: two CCDs of 8 SMT cores, the V-Cache L3 on CCD0 (X3D-PLACEMENT).
    pub fn reference() -> Machine {
        let ccd = |l3_mib: u64| CpuGroup {
            cores: 8,
            smt: true,
            kind: "ccd",
            efficiency_class: 0,
            l3_bytes: l3_mib << 20,
        };
        Machine {
            vendor: "AuthenticAMD",
            name: "AMD Ryzen 9 9950X3D 16-Core Processor",
            groups: vec![ccd(96), ccd(32)],
        }
    }

    /// The Ryzen 9 7950X of cpu-support.md §8.1: two CCDs of 8 SMT cores with the same L3, no V-Cache.
    pub fn ryzen_7950x() -> Machine {
        let mut m = Machine::reference();
        m.name = "AMD Ryzen 9 7950X 16-Core Processor";
        for g in &mut m.groups {
            g.l3_bytes = 32 << 20;
        }
        m
    }

    /// The i9-13900K of cpu-support.md §8.1: 8 P-cores with SMT (efficiency class 1), then four clusters of 4
    /// E-cores (class 0); 32 logical processors, as the reference machine.
    pub fn i9_13900k() -> Machine {
        let mut groups = vec![CpuGroup {
            cores: 8,
            smt: true,
            kind: "p_cores",
            efficiency_class: 1,
            l3_bytes: 0,
        }];
        groups.extend((0..4).map(|_| CpuGroup {
            cores: 4,
            smt: false,
            kind: "e_cluster",
            efficiency_class: 0,
            l3_bytes: 0,
        }));
        Machine {
            vendor: "GenuineIntel",
            name: "13th Gen Intel(R) Core(TM) i9-13900K",
            groups,
        }
    }

    fn intel(&self) -> bool {
        self.vendor == "GenuineIntel"
    }

    pub fn logical_processors(&self) -> u16 {
        self.groups.iter().map(CpuGroup::lps).sum()
    }

    /// The group, core and SMT position (0 or 1; 0 without SMT) of logical processor `lp`, cores numbered across
    /// the groups.
    fn place(&self, lp: u16) -> Option<(u16, u16, u16, bool)> {
        let (mut first_lp, mut first_core) = (0u16, 0u16);
        for (g, group) in (0u16..).zip(&self.groups) {
            if lp < first_lp + group.lps() {
                let local = lp - first_lp;
                return Some(if group.smt {
                    (g, first_core + local / 2, local % 2, true)
                } else {
                    (g, first_core + local, 0, false)
                });
            }
            first_lp += group.lps();
            first_core += group.cores;
        }
        None
    }

    fn lp_entity(&self, lp: u16) -> EntityKey {
        let (g, core, _, _) = self.place(lp).unwrap_or((0, lp, 0, false));
        EntityKey::cpu_logical(0, g, core, lp)
    }

    /// The series this machine stores for the classifier: every [`crate::mapper::READS`] pair on its entities
    /// (Wi-Fi signal on the Wi-Fi interface only, NVMe health on the NVMe disk only, the IntelMSR series on an
    /// Intel machine only), and last ADLX's `gpu.util` of each GPU ([`VENDOR_UTIL_SOURCE`]), so that the existing
    /// series keep their positions.
    pub fn series(&self) -> Vec<SeriesDesc> {
        let mut out = Vec::new();
        for (metric, form) in crate::mapper::READS {
            if crate::mapper::INTEL_READS.contains(metric) && !self.intel() {
                continue;
            }
            let entities: Vec<EntityKey> = match form {
                EntityForm::Sys => vec![EntityKey::system()],
                EntityForm::Mem => vec![EntityKey::memory()],
                EntityForm::CpuPackage => vec![EntityKey::cpu_package(0)],
                EntityForm::CpuCcd => (0u16..)
                    .zip(&self.groups)
                    .map(|(g, _)| EntityKey::cpu_ccd(0, g))
                    .collect(),
                EntityForm::CpuLogical => (0..self.logical_processors())
                    .map(|lp| self.lp_entity(lp))
                    .collect(),
                EntityForm::Gpu => gpu_entities().to_vec(),
                EntityForm::Disk => {
                    let [nvme, hdd] = disk_entities();
                    if matches!(*metric, "disk.temp" | "disk.throttle.time") {
                        vec![nvme]
                    } else {
                        vec![nvme, hdd]
                    }
                }
                EntityForm::Net => {
                    let [wifi, eth] = net_entities();
                    if *metric == "net.wifi.rssi" {
                        vec![wifi]
                    } else {
                        vec![wifi, eth]
                    }
                }
                _ => Vec::new(),
            };
            let Some(source) = source_of(metric, *form) else {
                continue;
            };
            for e in entities {
                if let Ok(d) = metrics::desc(metric, e, source) {
                    out.push(d);
                }
            }
        }
        for e in gpu_entities() {
            if let Ok(d) = metrics::desc("gpu.util", e, VENDOR_UTIL_SOURCE) {
                out.push(d);
            }
        }
        out
    }

    /// The inventory facts of this machine (sensors.md §12 keys read by `MachineFacts::from_items`): the
    /// reference machine's display, GPUs and disks, and this machine's CPU.
    pub fn facts(&self) -> Vec<Item> {
        let mut items: Vec<(String, String)> = [
            ("display.0.mode", "3840x2160 60 Hz"),
            ("display.0.vrr", "not advertised"),
            ("gpu.0.device", "1002:7550"),
            ("gpu.0.kind", "discrete"),
            ("gpu.0.dedicated_bytes", "16974905344"),
            ("gpu.0.hags", "on"),
            ("gpu.1.device", "1002:7551"),
            ("gpu.1.kind", "integrated"),
            ("gpu.1.dedicated_bytes", "536870912"),
            ("gpu.1.hags", "off"),
            ("disk.0.model", "A Fixture NVMe"),
            ("disk.0.class", "nvme"),
            ("disk.1.model", "B Fixture HDD"),
            ("disk.1.class", "hdd"),
        ]
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
        for (g, group) in (0u16..).zip(&self.groups) {
            if group.l3_bytes > 0 {
                items.push((
                    format!("cpu.pkg0.ccd{g}.l3_bytes"),
                    group.l3_bytes.to_string(),
                ));
            }
        }
        items.push(("cpu.vendor".to_owned(), self.vendor.to_owned()));
        items.push(("cpu.name".to_owned(), self.name.to_owned()));
        for (g, group) in (0u16..).zip(&self.groups) {
            items.push((format!("cpu.pkg0.ccd{g}.kind"), group.kind.to_owned()));
        }
        for (g, group) in (0u16..).zip(&self.groups) {
            items.push((
                format!("cpu.pkg0.ccd{g}.efficiency_class"),
                group.efficiency_class.to_string(),
            ));
        }
        items
            .iter()
            .filter_map(|(k, v)| Item::new(k, v).ok())
            .collect()
    }
}

/// The GPU entities of the reference machine in classifier order: the dGPU (index 0), then the iGPU.
pub fn gpu_entities() -> [EntityKey; 2] {
    [
        EntityKey::gpu(r"PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_C0\FIXTURE&0")
            .unwrap_or_else(|_| EntityKey::system()),
        EntityKey::gpu(r"PCI\VEN_1002&DEV_7551&SUBSYS_00000000&REV_C0\FIXTURE&1")
            .unwrap_or_else(|_| EntityKey::system()),
    ]
}

/// The disk entities in classifier order: C: (NVMe, index 0), D: (HDD, index 1).
pub fn disk_entities() -> [EntityKey; 2] {
    [
        EntityKey::disk("A Fixture NVMe", "0").unwrap_or_else(|_| EntityKey::system()),
        EntityKey::disk("B Fixture HDD", "1").unwrap_or_else(|_| EntityKey::system()),
    ]
}

/// The interface entities in classifier order: Wi-Fi (index 0), Ethernet (index 1).
pub fn net_entities() -> [EntityKey; 2] {
    [
        EntityKey::net("00000000-0000-0000-0000-000000000001")
            .unwrap_or_else(|_| EntityKey::system()),
        EntityKey::net("00000000-0000-0000-0000-000000000002")
            .unwrap_or_else(|_| EntityKey::system()),
    ]
}

/// The source of the vendor library's `gpu.util` on the reference machine's AMD GPUs (ADLX): it carries
/// [`crate::signals::GpuSignals::util_vendor`], PDH's `gpu.util` the overall value (REL-F05).
pub const VENDOR_UTIL_SOURCE: &str = "adlx";

/// The source of a metric on an entity form: the first catalogue row of that form (the NVMe source for a
/// disk metric the HDD would read from ATA is good enough for fixtures).
fn source_of(metric: &str, form: EntityForm) -> Option<&'static str> {
    metrics::rows(metric)
        .find(|r| r.entities.contains(&form))
        .map(|r| r.source)
}

/// The series the reference machine stores for the classifier ([`Machine::series`]; an AMD CPU: no IntelMSR
/// series).
pub fn reference_series() -> Vec<SeriesDesc> {
    Machine::reference().series()
}

/// The inventory facts of the reference machine ([`Machine::facts`]).
pub fn reference_facts() -> Vec<Item> {
    Machine::reference().facts()
}

/// Encodes a trace second by second; keeps the cumulative counters that the stored deltas come from.
#[derive(Debug, Clone, Default)]
pub struct Synth {
    machine: Machine,
    /// The keys of the machine's [`Machine::series`]: values of other keys are not produced.
    keys: BTreeSet<SeriesKey>,
    prev_compressed: f64,
    prev_evicted: [Option<u64>; 2],
    prev_thermal: [Option<u64>; 2],
}

impl Synth {
    /// The reference machine's encoder.
    pub fn new() -> Synth {
        Synth::on(Machine::reference())
    }

    /// The encoder of `machine`'s series.
    pub fn on(machine: Machine) -> Synth {
        Synth {
            keys: machine.series().into_iter().map(|d| d.key).collect(),
            machine,
            // A plausible Memory Compression working set at the start, so that a shrinking input stays positive.
            prev_compressed: 512.0 * 1024.0 * 1024.0,
            ..Synth::default()
        }
    }

    /// The values (SI units) of the machine's [`Machine::series`] for one second; `None` where the input has no
    /// value.
    pub fn values(&mut self, i: &SecondInput) -> Vec<(SeriesKey, Option<f64>)> {
        let mut out = Vec::new();
        let keys = &self.keys;
        let machine = &self.machine;
        let lps = machine.logical_processors();
        let mut put = |metric: &str, entity: EntityKey, value: Option<f64>| {
            let form = EntityForm::of(&entity);
            if let Some(source) = form.and_then(|f| source_of(metric, f))
                && let Ok(d) = metrics::desc(metric, entity, source)
                && keys.contains(&d.key)
            {
                out.push((d.key, value.filter(|v| v.is_finite())));
            }
        };
        let sys = EntityKey::system;
        let pkg = || EntityKey::cpu_package(0);

        // CPU: per-processor busy such that the unparked mean is u and the mean of the busier sibling u_core (a
        // core without SMT reads u).
        let n = i
            .cpu
            .unparked
            .map_or(lps, |n| u16::try_from(n).unwrap_or(u16::MAX))
            .min(lps);
        let lp_values: Vec<Option<f64>> = match (i.cpu.busy, i.cpu.busy_core) {
            (None, None) => vec![None; usize::from(lps)],
            (u, uc) => {
                let u = u.or(uc).unwrap_or(0.0).clamp(0.0, 1.0);
                // The busier sibling: u_core, but at least u (a fixture may set u above u_core).
                let a = uc.unwrap_or(u).clamp(0.0, 1.0).max(u);
                let b = (2.0 * u - a).clamp(0.0, a);
                let parked = i.cpu.parked_max_busy.unwrap_or(0.0).clamp(0.0, 1.0);
                let mut v: Vec<Option<f64>> = (0..lps)
                    .map(|lp| {
                        Some(if lp >= n {
                            parked
                        } else {
                            match machine.place(lp) {
                                Some((_, _, _, false)) => u,
                                Some((_, _, 0, true)) | None => a,
                                Some(_) => b,
                            }
                        })
                    })
                    .collect();
                if let (Some(m), Some(first)) = (i.cpu.max_lp_busy, v.first_mut())
                    && n > 0
                {
                    *first = Some(m.clamp(0.0, 1.0).max(a));
                }
                v
            }
        };
        for (lp, value) in (0..lps).zip(lp_values) {
            put("cpu.busy", machine.lp_entity(lp), value);
            put(
                "cpu.parked",
                machine.lp_entity(lp),
                i.cpu.unparked.map(|_| if lp >= n { 1.0 } else { 0.0 }),
            );
        }
        for (c, _) in (0u16..).zip(&machine.groups) {
            put(
                "cpu.busy",
                EntityKey::cpu_ccd(0, c),
                i.cpu.ccd_busy.get(usize::from(c)).copied(),
            );
        }
        // The broker's IntelMSR reads (produced for an Intel machine only: the other keys are not its series).
        let msr = i.cpu.msr.as_ref();
        put(
            "cpu.temp.package",
            pkg(),
            msr.and_then(|m| m.package_temp_c),
        );
        put("cpu.temp.limit", pkg(), msr.and_then(|m| m.temp_limit_c));
        put(
            "cpu.throttle",
            pkg(),
            msr.and_then(|m| m.throttle).map(f64::from),
        );
        put("cpu.pl1.limit", pkg(), msr.and_then(|m| m.pl1_w));
        put("cpu.pl2.limit", pkg(), msr.and_then(|m| m.pl2_w));
        put("cpu.pl1.time", pkg(), msr.and_then(|m| m.pl1_time_s));
        put("cpu.freq.actual", pkg(), i.cpu.freq_mhz.map(|f| f * 1e6));
        put("cpu.power.package", pkg(), i.cpu.package_power_w);
        put("cpu.dpc", pkg(), i.cpu.dpc_time);
        put("cpu.interrupt", pkg(), i.cpu.interrupt_time);
        put("cpu.tctl", pkg(), i.cpu.sdk.and_then(|s| s.tctl_c));
        put(
            "cpu.htc.limit",
            pkg(),
            i.cpu.sdk.and_then(|s| s.chtc_limit_c),
        );
        put("cpu.ppt", pkg(), i.cpu.sdk.and_then(|s| s.ppt_w));
        put(
            "cpu.ppt.limit",
            pkg(),
            i.cpu.sdk.and_then(|s| s.ppt_limit_w),
        );
        put("cpu.queue.ready", sys(), i.cpu.ready_threads);
        let top = i.processes.as_deref().and_then(|ps| {
            ps.iter()
                .filter_map(|p| p.top_thread.map(|t| (t.busy, p.saturated_threads)))
                .max_by(|a, b| a.0.total_cmp(&b.0))
        });
        put(
            "cpu.thread.max_busy",
            sys(),
            top.map(|t| t.0.clamp(0.0, 1.0)),
        );
        put("cpu.thread.saturated", sys(), top.map(|t| f64::from(t.1)));

        // Memory.
        let m = &i.mem;
        let mem = EntityKey::memory;
        put("mem.total", mem(), Some(RAM_BYTES));
        put("mem.available", mem(), m.available.map(|a| a * RAM_BYTES));
        let limit = m.commit_limit_bytes.map(|b| b as f64);
        // The ratio wins over the byte count: fixtures change `c` without the bytes.
        let commit = m
            .commit
            .zip(limit)
            .map(|(c, l)| c * l)
            .or_else(|| m.commit_bytes.map(|b| b as f64));
        put("mem.commit", mem(), commit);
        put("mem.commit.limit", mem(), limit);
        put("mem.standby", mem(), m.standby.map(|s| s * RAM_BYTES));
        put("mem.pages_input", mem(), m.pages_input_per_s);
        let compressed = m.compression_growth_bytes_per_s.map(|g| {
            self.prev_compressed = (self.prev_compressed + g).max(0.0);
            self.prev_compressed
        });
        put("mem.compressed", mem(), compressed);

        // GPUs.
        for (a, e) in gpu_entities().into_iter().enumerate() {
            let g = i.gpu(a);
            let get = |f: fn(&crate::signals::GpuSignals) -> Option<f64>| g.and_then(f);
            put("gpu.util.3d", e.clone(), get(|g| g.util_3d));
            put("gpu.util.compute", e.clone(), get(|g| g.util_compute));
            put("gpu.util.copy", e.clone(), get(|g| g.util_copy));
            put(
                "gpu.util.video_codec",
                e.clone(),
                get(|g| g.util_video_codec),
            );
            put("gpu.util.other", e.clone(), get(|g| g.util_other));
            put("gpu.util", e.clone(), get(|g| g.util));
            put(
                "gpu.vram.dedicated",
                e.clone(),
                g.and_then(|g| g.local_bytes).map(|b| b as f64),
            );
            let total = g.and_then(|g| g.evicted_bytes_total);
            let delta = match (self.prev_evicted.get(a).copied().flatten(), total) {
                (Some(p), Some(t)) => Some(t.saturating_sub(p) as f64),
                (None, Some(_)) => Some(0.0),
                _ => None,
            };
            if let Some(slot) = self.prev_evicted.get_mut(a) {
                *slot = total;
            }
            put("gpu.vram.evicted", e.clone(), delta);
            put("gpu.temp.hotspot", e.clone(), get(|g| g.hotspot_c));
            put("gpu.power.board", e.clone(), get(|g| g.board_power_w));
            put("gpu.power.limit", e.clone(), get(|g| g.power_cap_w));
            put(
                "gpu.temp.hotspot.limit",
                e.clone(),
                get(|g| g.hotspot_limit_c),
            );
            put("gpu.util.memory", e.clone(), get(|g| g.mem_activity));
            // AI.1: the two processes holding the most GPU memory on the adapter, as the provider ranks them.
            let mut holders: Vec<(u32, u64, u64)> = i
                .processes
                .as_deref()
                .unwrap_or_default()
                .iter()
                .filter(|p| p.key.pid != 0)
                .map(|p| {
                    let g = p.gpu_on(a);
                    (p.key.pid, g.local_bytes, g.nonlocal_bytes)
                })
                .filter(|(_, l, n)| l.saturating_add(*n) > 0)
                .collect();
            holders.sort_by(|x, y| {
                y.1.saturating_add(y.2)
                    .cmp(&x.1.saturating_add(x.2))
                    .then(x.0.cmp(&y.0))
            });
            for (rank, name) in ["first", "second"].into_iter().enumerate() {
                let h = holders.get(rank);
                put(
                    &format!("gpu.proc.{name}.pid"),
                    e.clone(),
                    h.map(|h| f64::from(h.0)),
                );
                put(
                    &format!("gpu.proc.{name}.local"),
                    e.clone(),
                    h.map(|h| h.1 as f64),
                );
                put(
                    &format!("gpu.proc.{name}.non_local"),
                    e.clone(),
                    h.map(|h| h.2 as f64),
                );
            }
        }

        // Disks.
        for (k, e) in disk_entities().into_iter().enumerate() {
            let d = i.disks.iter().find(|d| d.disk == k);
            let rb = d.and_then(|d| d.read_bytes_per_s);
            let wb = d.and_then(|d| d.write_bytes_per_s);
            let bytes = rb.unwrap_or(0.0) + wb.unwrap_or(0.0);
            let n_ops = d
                .and_then(|d| d.avg_transfer_bytes)
                .filter(|a| *a > 0.0 && bytes > 0.0)
                .map_or(100.0, |a| bytes / a);
            let (rl, wl) = (
                d.and_then(|d| d.read_latency_ms.or(d.latency_ms)),
                d.and_then(|d| d.write_latency_ms.or(d.latency_ms)),
            );
            // Split the operations so that the weighted latency is the input's mean latency.
            let read_share = match (d.and_then(|d| d.latency_ms), rl, wl) {
                (Some(l), Some(r), Some(w)) if (r - w).abs() > 1e-12 => {
                    ((l - w) / (r - w)).clamp(0.0, 1.0)
                }
                _ => 0.5,
            };
            let lat_known = rl.is_some() || wl.is_some();
            put("disk.busy", e.clone(), d.and_then(|d| d.busy));
            put("disk.read.bytes", e.clone(), rb);
            put("disk.write.bytes", e.clone(), wb);
            put(
                "disk.read.ops",
                e.clone(),
                d.filter(|_| lat_known || bytes > 0.0)
                    .map(|_| n_ops * read_share),
            );
            put(
                "disk.write.ops",
                e.clone(),
                d.filter(|_| lat_known || bytes > 0.0)
                    .map(|_| n_ops * (1.0 - read_share)),
            );
            put("disk.read.latency", e.clone(), rl.map(|l| l / 1000.0));
            put("disk.write.latency", e.clone(), wl.map(|l| l / 1000.0));
            put("disk.queue", e.clone(), d.and_then(|d| d.queue));
            put("disk.temp", e.clone(), d.and_then(|d| d.composite_c));
            let total = d.and_then(|d| d.nvme_thermal_events);
            let delta = match (self.prev_thermal.get(k).copied().flatten(), total) {
                (Some(p), Some(t)) => Some(t.saturating_sub(p) as f64),
                (None, Some(_)) => Some(0.0),
                _ => None,
            };
            if let Some(slot) = self.prev_thermal.get_mut(k) {
                *slot = total;
            }
            put("disk.throttle.time", e, delta);
        }

        // Interfaces.
        for (k, e) in net_entities().into_iter().enumerate() {
            let n = i.nets.iter().find(|n| n.interface == k);
            put("net.rx", e.clone(), n.and_then(|n| n.rx_bytes_per_s));
            put("net.tx", e.clone(), n.and_then(|n| n.tx_bytes_per_s));
            put(
                "net.link.rx",
                e.clone(),
                n.and_then(|n| n.phy_bps).map(|b| b / 8.0),
            );
            put(
                "net.link.tx",
                e.clone(),
                n.and_then(|n| n.phy_bps).map(|b| b / 8.0),
            );
            put("net.wifi.rssi", e.clone(), n.and_then(|n| n.rssi_dbm));
            put("net.rx.errors", e.clone(), n.and_then(|n| n.errors_per_s));
            put(
                "net.tx.errors",
                e.clone(),
                n.and_then(|n| n.errors_per_s).map(|_| 0.0),
            );
            put(
                "net.rx.discards",
                e.clone(),
                n.and_then(|n| n.errors_per_s).map(|_| 0.0),
            );
            put(
                "net.tx.discards",
                e,
                n.and_then(|n| n.errors_per_s).map(|_| 0.0),
            );
        }

        // Frame timing.
        put(
            "frame.time.p50",
            sys(),
            i.frames.and_then(|f| f.frame_ms).map(|f| f / 1000.0),
        );
        put(
            "frame.time.p99",
            sys(),
            i.frames.and_then(|f| f.frame_p99_ms).map(|f| f / 1000.0),
        );
        let ms = |v: Option<f64>| v.map(|x| x / 1000.0);
        put("frame.fps", sys(), i.frames.and_then(|f| f.fps));
        put(
            "frame.cpu.busy",
            sys(),
            ms(i.frames.and_then(|f| f.cpu_busy_ms)),
        );
        put(
            "frame.cpu.wait",
            sys(),
            ms(i.frames.and_then(|f| f.cpu_wait_ms)),
        );
        put(
            "frame.gpu.busy",
            sys(),
            ms(i.frames.and_then(|f| f.gpu_busy_ms)),
        );
        put(
            "frame.sync_interval",
            sys(),
            i.frames.and_then(|f| f.sync_interval).map(f64::from),
        );
        put(
            "frame.present_mode",
            sys(),
            i.frames.and_then(|f| f.present_mode).map(f64::from),
        );
        put("frame.dropped", sys(), i.frames.and_then(|f| f.dropped));
        put(
            "frame.pid",
            sys(),
            i.frames
                .filter(|f| f.process.pid != 0)
                .map(|f| f64::from(f.process.pid)),
        );

        // Agent session: the Game Mode setting (on whenever Game Mode is active) and the Interactive flag.
        let flag = |b: bool| if b { 1.0 } else { 0.0 };
        put("session.game_mode", sys(), i.session.game_mode.map(flag));
        put(
            "session.interactive",
            sys(),
            i.session.interactive.map(flag),
        );
        // REL-F05: the vendor library's overall reading, in ADLX's `gpu.util` (the last series of the machine).
        for (a, e) in gpu_entities().into_iter().enumerate() {
            let value = i.gpu(a).and_then(|g| g.util_vendor);
            if let Ok(d) = metrics::desc("gpu.util", e, VENDOR_UTIL_SOURCE)
                && keys.contains(&d.key)
            {
                out.push((d.key, value.filter(|v| v.is_finite())));
            }
        }
        out
    }
}

/// The process rows of one second as the process provider sends them (live form, before the store quantizes
/// them): the union of the top [`TOP_N`] by CPU time, private bytes, I/O and GPU engine use (the busiest class
/// from [`GPU_RANK_MIN`]; a process's GPU use is its busiest adapter per class, as the provider measures it);
/// the others in the "other" bucket; the foreground of the input when its row is kept. `None` when the input
/// has no process snapshot.
pub fn process_tick(i: &SecondInput) -> Option<ProcessTick> {
    let procs = i.processes.as_deref()?;
    let rows: Vec<ProcessRow> = procs
        .iter()
        .filter(|p| p.key.pid != 0)
        .map(|p| ProcessRow {
            pid: u64::from(p.key.pid),
            create_time: p.key.create_time,
            parent_pid: p.parent.map_or(0, |k| u64::from(k.pid)),
            image: Arc::from(p.image.as_str()),
            cpu_time: Some((p.cpu.max(0.0) * 1e7).round() as i64),
            working_set: p.private_bytes,
            private_bytes: p.private_bytes,
            io_read_bytes: Some(p.io_bytes_per_s.max(0.0).round() as u64),
            io_write_bytes: Some(0),
            threads: p.saturated_threads.max(1),
            max_thread_busy: p.top_thread.map(|t| t.busy),
            busiest_thread_id: p.top_thread.map(|t| u64::from(t.tid)),
            saturated_threads: p.saturated_threads,
            // The reference machine's processes run in the console session.
            session: Some(1),
            // A `perfy run` tree (DEC-99 item 4) is stored as its rows' run flag.
            in_run: matches!(
                p.label,
                Some(crate::workload::Workload::Build | crate::workload::Workload::Render)
            ),
            run_render: p.label == Some(crate::workload::Workload::Render),
            gpu: Some(p.gpu.iter().fold(GpuUse::default(), |a, g| GpuUse {
                util_3d: a.util_3d.max(g.util_3d),
                util_compute: a.util_compute.max(g.util_compute),
                util_video_codec: a.util_video_codec.max(g.util_video_codec),
            })),
        })
        .collect();
    let mut keep = BTreeSet::new();
    let mut rank = |key: &dyn Fn(&ProcessRow) -> i128| {
        let mut idx: Vec<(usize, &ProcessRow)> = rows.iter().enumerate().collect();
        idx.sort_by_key(|&(_, r)| (std::cmp::Reverse(key(r)), r.pid, r.create_time));
        keep.extend(idx.into_iter().map(|(j, _)| j).take(TOP_N));
    };
    rank(&|r| i128::from(r.cpu_time.unwrap_or(0)));
    rank(&|r| i128::from(r.private_bytes));
    rank(&|r| i128::from(r.io_bytes()));
    // GPU: only processes from the floor are ranked, as the provider does.
    let busiest = |r: &ProcessRow| r.gpu.map_or(0.0, |g| g.busiest());
    let mut gpu_users: Vec<(usize, &ProcessRow)> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.gpu.is_some_and(|g| g.busiest() >= GPU_RANK_MIN))
        .collect();
    gpu_users.sort_by(|&(_, ra), &(_, rb)| {
        busiest(rb)
            .total_cmp(&busiest(ra))
            .then((ra.pid, ra.create_time).cmp(&(rb.pid, rb.create_time)))
    });
    keep.extend(gpu_users.into_iter().map(|(j, _)| j).take(TOP_N));
    let mut tick = ProcessTick {
        rows: Vec::new(),
        other: OtherBucket::default(),
        foreground: None,
    };
    for (j, r) in rows.into_iter().enumerate() {
        if keep.contains(&j) {
            tick.rows.push(r);
        } else {
            tick.other.absorb(&r);
        }
    }
    tick.foreground = i
        .session
        .foreground
        .map(|k| (u64::from(k.pid), k.create_time))
        .filter(|k| tick.rows.iter().any(|r| r.key() == *k));
    Some(tick)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reference_series_are_catalogued_and_unique() {
        let series = reference_series();
        let keys: BTreeSet<&SeriesKey> = series.iter().map(|d| &d.key).collect();
        assert_eq!(keys.len(), series.len());
        for d in &series {
            assert!(metrics::check(d).is_ok(), "{:?}", d.key);
        }
    }

    fn inventory_of(m: &Machine) -> crate::inventory::Inventory {
        let keys: Vec<SeriesKey> = m.series().into_iter().map(|d| d.key).collect();
        let layout = crate::mapper::Layout::new(
            (0u32..)
                .zip(&keys)
                .map(|(i, k)| (perfy_model::identity::SeriesId(i), k)),
        );
        layout.inventory(&crate::mapper::MachineFacts::from_items(&m.facts()))
    }

    #[test]
    fn every_machine_has_catalogued_unique_series() {
        for m in [
            Machine::reference(),
            Machine::ryzen_7950x(),
            Machine::i9_13900k(),
        ] {
            let series = m.series();
            let keys: BTreeSet<&SeriesKey> = series.iter().map(|d| &d.key).collect();
            assert_eq!(keys.len(), series.len(), "{}", m.name);
            for d in &series {
                assert!(metrics::check(d).is_ok(), "{}: {:?}", m.name, d.key);
            }
            let intel = series
                .iter()
                .filter(|d| crate::mapper::INTEL_READS.contains(&d.key.metric.as_str()))
                .count();
            assert_eq!(intel > 0, m.vendor == "GenuineIntel", "{}", m.name);
        }
    }

    #[test]
    fn the_reference_machine_gives_the_reference_inventory_groups() {
        let inv = inventory_of(&Machine::reference());
        let reference = crate::inventory::Inventory::reference_machine();
        assert_eq!(inv.logical_processors, reference.logical_processors);
        assert_eq!(inv.ccds, reference.ccds);
        assert_eq!(inv.cpu.vendor, reference.cpu.vendor);
    }

    #[test]
    fn the_other_machines_give_their_groups_through_the_store() {
        use crate::inventory::GroupKind;
        let amd = inventory_of(&Machine::ryzen_7950x());
        assert_eq!(amd.logical_processors, 32);
        assert!(amd.ccds.iter().all(|c| !c.vcache && c.lps == 16), "{amd:?}");
        let intel = inventory_of(&Machine::i9_13900k());
        assert_eq!(intel.logical_processors, 32);
        let groups: Vec<_> = intel
            .ccds
            .iter()
            .map(|c| (c.kind, c.efficiency_class, c.lps))
            .collect();
        let mut expected = vec![(Some(GroupKind::PCores), Some(1), 16)];
        expected.extend([(Some(GroupKind::ECluster), Some(0), 4); 4]);
        assert_eq!(groups, expected);
        assert_eq!(
            intel.cpu.vendor,
            Some(crate::advice::cpus::CpuVendor::Intel)
        );
    }

    #[test]
    fn values_follow_the_machine_layout_and_the_intel_reads() {
        let mut i = SecondInput::empty(perfy_model::time::Timestamp::from_secs(0));
        i.cpu.busy = Some(0.5);
        i.cpu.busy_core = Some(0.8);
        i.cpu.ccd_busy = vec![0.1, 0.2, 0.3, 0.4, 0.5];
        i.cpu.msr = Some(crate::signals::MsrSignals {
            throttle: Some(4),
            pl1_w: Some(125.0),
            ..crate::signals::MsrSignals::default()
        });
        let m = Machine::i9_13900k();
        let values = Synth::on(m.clone()).values(&i);
        let get = |metric: &str, e: EntityKey| {
            values
                .iter()
                .find(|(k, _)| k.metric.as_str() == metric && k.entity == e)
                .and_then(|(_, v)| *v)
        };
        let busy = |lp: u16| get("cpu.busy", m.lp_entity(lp)).unwrap_or(f64::NAN);
        // P-core siblings (0.8, 0.2), E-cores 0.5 each: the mean of the 32 is 0.5.
        assert!((busy(0) - 0.8).abs() < 1e-12, "{}", busy(0));
        assert!((busy(1) - 0.2).abs() < 1e-12, "{}", busy(1));
        assert!((busy(16) - 0.5).abs() < 1e-12, "{}", busy(16));
        let mean = (0..32).map(busy).sum::<f64>() / 32.0;
        assert!((mean - 0.5).abs() < 1e-12, "{mean}");
        assert_eq!(m.lp_entity(16), EntityKey::cpu_logical(0, 1, 8, 16));
        assert_eq!(m.lp_entity(31), EntityKey::cpu_logical(0, 4, 23, 31));
        assert_eq!(get("cpu.busy", EntityKey::cpu_ccd(0, 4)), Some(0.5));
        let pkg = EntityKey::cpu_package(0);
        assert_eq!(get("cpu.throttle", pkg.clone()), Some(4.0));
        assert_eq!(get("cpu.pl1.limit", pkg.clone()), Some(125.0));
        assert_eq!(get("cpu.pl2.limit", pkg.clone()), None);
        let amd = Synth::new().values(&i);
        assert!(
            amd.iter()
                .all(|(k, _)| !crate::mapper::INTEL_READS.contains(&k.metric.as_str())),
            "no IntelMSR series on the reference machine"
        );
    }

    #[test]
    fn entity_orders_match_the_reference_inventory() {
        let mut g = gpu_entities().to_vec();
        g.sort();
        assert_eq!(g, gpu_entities().to_vec(), "dGPU first");
        let mut d = disk_entities().to_vec();
        d.sort();
        assert_eq!(d, disk_entities().to_vec(), "NVMe first");
        let mut n = net_entities().to_vec();
        n.sort();
        assert_eq!(n, net_entities().to_vec(), "Wi-Fi first");
    }
}
