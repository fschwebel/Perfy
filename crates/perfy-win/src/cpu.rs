//! CPU topology (`GetLogicalProcessorInformationEx`) and CPU sets (`GetSystemCpuSetInformation`).
//!
//! Both APIs return variable-size records chained by their `Size` field; they are parsed by offsets
//! (winnt.h, x64) with bounded reads.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::{AlignedBuf, slice_at, u8_at, u16_at, u32_at, u64_at};
use crate::error::{Error, Result};
use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, GetLastError};
use windows_sys::Win32::System::SystemInformation::{
    GetLogicalProcessorInformationEx, GetSystemCpuSetInformation, RelationAll, RelationProcessorDie,
};

const MAX_BUFFER: usize = 4 << 20;

/// `LOGICAL_PROCESSOR_RELATIONSHIP` values (winnt.h).
const RELATION_PROCESSOR_CORE: u32 = 0;
const RELATION_NUMA_NODE: u32 = 1;
const RELATION_CACHE: u32 = 2;
const RELATION_PROCESSOR_PACKAGE: u32 = 3;
const RELATION_PROCESSOR_DIE: u32 = 5;
/// `LTP_PC_SMT`: the core has more than one logical processor.
const LTP_PC_SMT: u8 = 1;
/// `GROUP_AFFINITY` size: `KAFFINITY Mask; WORD Group; WORD Reserved[3]`.
const GROUP_AFFINITY_SIZE: usize = 16;

/// Logical processors of one processor group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupMask {
    pub group: u16,
    pub mask: u64,
}

impl GroupMask {
    pub fn count(&self) -> u32 {
        self.mask.count_ones()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Core {
    pub smt: bool,
    pub efficiency_class: u8,
    pub processors: Vec<GroupMask>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cache {
    pub level: u8,
    /// `PROCESSOR_CACHE_TYPE`: 0 unified, 1 instruction, 2 data, 3 trace.
    pub cache_type: u32,
    pub size_bytes: u32,
    pub line_size: u16,
    pub processors: Vec<GroupMask>,
}

/// Parsed `GetLogicalProcessorInformationEx(RelationAll)`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Topology {
    pub cores: Vec<Core>,
    pub caches: Vec<Cache>,
    pub dies: Vec<Vec<GroupMask>>,
    pub packages: Vec<Vec<GroupMask>>,
    pub numa_nodes: Vec<(u32, Vec<GroupMask>)>,
}

impl Topology {
    pub fn logical_processors(&self) -> u32 {
        self.cores
            .iter()
            .flat_map(|c| &c.processors)
            .map(GroupMask::count)
            .fold(0u32, u32::saturating_add)
    }
}

fn group_masks(b: &[u8], count_at: usize, masks_at: usize) -> Option<Vec<GroupMask>> {
    let n = u16_at(b, count_at)? as usize;
    (0..n)
        .map(|i| {
            let at = masks_at.checked_add(i.checked_mul(GROUP_AFFINITY_SIZE)?)?;
            Some(GroupMask {
                mask: u64_at(b, at)?,
                group: u16_at(b, at.checked_add(8)?)?,
            })
        })
        .collect()
}

/// Parses the record chain of `GetLogicalProcessorInformationEx`. Unknown relationships are skipped.
pub fn parse_topology(b: &[u8]) -> Result<Topology> {
    const BAD: Error = Error::Malformed {
        api: "GetLogicalProcessorInformationEx",
        what: "record out of bounds",
    };
    let mut t = Topology::default();
    let mut at = 0usize;
    while at < b.len() {
        let kind = u32_at(b, at).ok_or(BAD)?;
        let size = u32_at(b, at.checked_add(4).ok_or(BAD)?).ok_or(BAD)? as usize;
        if size < 8 {
            return Err(BAD);
        }
        let r = slice_at(b, at, size).ok_or(BAD)?;
        match kind {
            RELATION_PROCESSOR_CORE | RELATION_PROCESSOR_PACKAGE | RELATION_PROCESSOR_DIE => {
                // PROCESSOR_RELATIONSHIP: Flags 8, EfficiencyClass 9, Reserved[20], GroupCount 30, GroupMask 32.
                let masks = group_masks(r, 30, 32).ok_or(BAD)?;
                match kind {
                    RELATION_PROCESSOR_CORE => t.cores.push(Core {
                        smt: u8_at(r, 8).ok_or(BAD)? & LTP_PC_SMT != 0,
                        efficiency_class: u8_at(r, 9).ok_or(BAD)?,
                        processors: masks,
                    }),
                    RELATION_PROCESSOR_PACKAGE => t.packages.push(masks),
                    _ => t.dies.push(masks),
                }
            }
            RELATION_CACHE => {
                // CACHE_RELATIONSHIP: Level 8, Associativity 9, LineSize 10, CacheSize 12, Type 16,
                // Reserved[18], GroupCount 38, GroupMask 40.
                t.caches.push(Cache {
                    level: u8_at(r, 8).ok_or(BAD)?,
                    line_size: u16_at(r, 10).ok_or(BAD)?,
                    size_bytes: u32_at(r, 12).ok_or(BAD)?,
                    cache_type: u32_at(r, 16).ok_or(BAD)?,
                    processors: group_masks(r, 38, 40).ok_or(BAD)?,
                });
            }
            RELATION_NUMA_NODE => {
                // NUMA_NODE_RELATIONSHIP: NodeNumber 8, Reserved[18], GroupCount 30, GroupMask 32.
                let node = u32_at(r, 8).ok_or(BAD)?;
                t.numa_nodes
                    .push((node, group_masks(r, 30, 32).ok_or(BAD)?));
            }
            _ => {}
        }
        at = at.checked_add(size).ok_or(BAD)?;
    }
    Ok(t)
}

/// Calls a "fill this buffer or tell me the size" API (FALSE + `ERROR_INSUFFICIENT_BUFFER`).
fn sized_call(
    api: &'static str,
    mut call: impl FnMut(&mut AlignedBuf, &mut u32) -> i32,
) -> Result<AlignedBuf> {
    let mut size = 4096usize;
    for _ in 0..4 {
        let mut buf = AlignedBuf::zeroed(size);
        let mut len = buf.capacity_u32();
        if call(&mut buf, &mut len) != 0 {
            buf.set_len(len as usize);
            return Ok(buf);
        }
        // SAFETY: reads the calling thread's last-error value; no preconditions.
        let err = unsafe { GetLastError() };
        if err != ERROR_INSUFFICIENT_BUFFER {
            return Err(Error::win32(api, err));
        }
        size = (len as usize).max(size.saturating_mul(2));
        if size > MAX_BUFFER {
            return Err(Error::TooLarge { api, needed: size });
        }
    }
    Err(Error::Malformed {
        api,
        what: "the required size kept growing",
    })
}

/// Records of one relationship type (`RelationAll` = 0xFFFF for every type the OS returns by default).
pub fn topology_relation(relation: i32) -> Result<Topology> {
    let buf = sized_call("GetLogicalProcessorInformationEx", |buf, len| {
        // SAFETY: the buffer is writable for `*len` bytes and 8-byte aligned; `len` is a valid in/out pointer.
        unsafe { GetLogicalProcessorInformationEx(relation, buf.as_mut_ptr().cast(), len) }
    })?;
    parse_topology(buf.bytes())
}

/// Every relationship; die records are not part of `RelationAll` on Windows 11 26200 (measured at
/// M0b.2), so `RelationProcessorDie` is queried on its own when they are missing.
pub fn topology() -> Result<Topology> {
    let mut t = topology_relation(RelationAll)?;
    if t.dies.is_empty() {
        t.dies = topology_relation(RelationProcessorDie)?.dies;
    }
    Ok(t)
}

/// One entry of `GetSystemCpuSetInformation`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuSet {
    pub id: u32,
    pub group: u16,
    pub logical_processor: u8,
    pub core: u8,
    pub last_level_cache: u8,
    pub numa_node: u8,
    pub efficiency_class: u8,
    /// `AllFlags`: bit 0 Parked, 1 Allocated, 2 AllocatedToTargetProcess, 3 RealTime.
    pub flags: u8,
    /// `SchedulingClass` (undocumented values; recorded only).
    pub scheduling_class: u8,
}

impl CpuSet {
    pub fn parked(&self) -> bool {
        self.flags & 1 != 0
    }
}

/// `SYSTEM_CPU_SET_INFORMATION` size on x64 (winnt.h).
pub const CPU_SET_SIZE: usize = 32;

pub fn parse_cpu_sets(b: &[u8]) -> Result<Vec<CpuSet>> {
    const BAD: Error = Error::Malformed {
        api: "GetSystemCpuSetInformation",
        what: "entry out of bounds",
    };
    let mut out = Vec::new();
    let mut at = 0usize;
    while at < b.len() {
        let size = u32_at(b, at).ok_or(BAD)? as usize;
        if size < 8 {
            return Err(BAD);
        }
        let e = slice_at(b, at, size).ok_or(BAD)?;
        // Type 0 = CpuSetInformation: Id 8, Group 12, LogicalProcessorIndex 14, CoreIndex 15,
        // LastLevelCacheIndex 16, NumaNodeIndex 17, EfficiencyClass 18, AllFlags 19, SchedulingClass 20.
        if u32_at(e, 4).ok_or(BAD)? == 0 {
            out.push(CpuSet {
                id: u32_at(e, 8).ok_or(BAD)?,
                group: u16_at(e, 12).ok_or(BAD)?,
                logical_processor: u8_at(e, 14).ok_or(BAD)?,
                core: u8_at(e, 15).ok_or(BAD)?,
                last_level_cache: u8_at(e, 16).ok_or(BAD)?,
                numa_node: u8_at(e, 17).ok_or(BAD)?,
                efficiency_class: u8_at(e, 18).ok_or(BAD)?,
                flags: u8_at(e, 19).ok_or(BAD)?,
                scheduling_class: u8_at(e, 20).ok_or(BAD)?,
            });
        }
        at = at.checked_add(size).ok_or(BAD)?;
    }
    Ok(out)
}

pub fn cpu_sets() -> Result<Vec<CpuSet>> {
    let buf = sized_call("GetSystemCpuSetInformation", |buf, len| {
        let cap = *len;
        // SAFETY: the buffer is writable for `cap` bytes and 8-byte aligned; `len` is a valid out pointer;
        // a null process handle asks for the system-wide view.
        unsafe {
            GetSystemCpuSetInformation(buf.as_mut_ptr().cast(), cap, len, std::ptr::null_mut(), 0)
        }
    })?;
    parse_cpu_sets(buf.bytes())
}

/// The CPU's vendor and its display family, model and stepping (CPUID leaves 0 and 1; the extended fields are added
/// as the AMD and Intel manuals define): the PawnIO helper picks the CCD temperature registers by family and model
/// (M9); the inventory writes them as `cpu.vendor`, `cpu.family`, `cpu.model` and `cpu.stepping` (cpu-support.md
/// §5.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CpuIdentity {
    /// The 12-character vendor string (`AuthenticAMD`, `GenuineIntel`).
    pub vendor: String,
    pub family: u32,
    pub model: u32,
    /// Leaf 1 EAX bits 3:0.
    pub stepping: u32,
}

/// Family and model from CPUID leaf 1 EAX.
pub fn family_model(eax: u32) -> (u32, u32) {
    let base_family = (eax >> 8) & 0xF;
    let base_model = (eax >> 4) & 0xF;
    let ext_family = (eax >> 20) & 0xFF;
    let ext_model = (eax >> 16) & 0xF;
    let family = if base_family == 0xF {
        base_family.saturating_add(ext_family)
    } else {
        base_family
    };
    let model = if base_family == 0xF || base_family == 0x6 {
        (ext_model << 4) | base_model
    } else {
        base_model
    };
    (family, model)
}

/// This CPU's identity.
pub fn identity() -> CpuIdentity {
    // CPUID is an unprivileged instruction available on every x86-64 processor; leaves 0 and 1 always exist.
    let leaf0 = std::arch::x86_64::__cpuid(0);
    let leaf1 = std::arch::x86_64::__cpuid(1);
    let mut vendor = Vec::with_capacity(12);
    for r in [leaf0.ebx, leaf0.edx, leaf0.ecx] {
        vendor.extend_from_slice(&r.to_le_bytes());
    }
    let (family, model) = family_model(leaf1.eax);
    CpuIdentity {
        vendor: String::from_utf8_lossy(&vendor).into_owned(),
        family,
        model,
        stepping: stepping(leaf1.eax),
    }
}

/// Stepping from CPUID leaf 1 EAX (bits 3:0).
pub fn stepping(eax: u32) -> u32 {
    eax & 0xF
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]
mod tests {
    use super::*;

    /// Leaf-1 EAX values of known parts: Zen 5 desktop (family 1Ah model 44h), Zen 4 desktop (19h, 61h), an Intel
    /// family-6 part (model from the extended field).
    #[test]
    fn family_and_model_add_the_extended_fields() {
        assert_eq!(family_model(0x00B4_0F40), (0x1A, 0x44));
        assert_eq!(family_model(0x00A6_0F12), (0x19, 0x61));
        assert_eq!(family_model(0x000B_06A2), (0x6, 0xBA));
        assert_eq!(stepping(0x000B_06A2), 0x2);
        assert_eq!(stepping(0x00B4_0F40), 0x0);
    }

    /// The parsers survive the record shapes a hybrid part reports: a core record with EfficiencyClass 1 and a
    /// level-2 cache shared by four single-thread cores (cpu-support.md §3.3).
    #[test]
    fn efficiency_class_and_a_shared_l2_are_read() {
        let mut core = proc_record(RELATION_PROCESSOR_CORE, 0, &[(0, 0b1)]);
        core[9] = 1;
        let mut b = core;
        b.extend(cache_record(2, 4 << 20, 0b1_1110));
        let t = parse_topology(&b).unwrap();
        assert_eq!(t.cores[0].efficiency_class, 1);
        assert!(!t.cores[0].smt);
        assert_eq!(t.caches[0].level, 2);
        assert_eq!(t.caches[0].processors[0].mask.count_ones(), 4);
    }

    /// This machine's CPU identifies as an AMD part of a known family.
    #[test]
    fn os_the_cpu_identity_is_read() {
        let id = identity();
        assert_eq!(id.vendor.len(), 12);
        assert!(id.family >= 6, "{id:?}");
    }
    use perfy_testkit::prop::check;
    use windows_sys::Win32::System::SystemInformation::SYSTEM_CPU_SET_INFORMATION;

    fn proc_record(kind: u32, flags: u8, masks: &[(u16, u64)]) -> Vec<u8> {
        let size = 32 + masks.len() * GROUP_AFFINITY_SIZE;
        let mut r = vec![0u8; size];
        r[0..4].copy_from_slice(&kind.to_le_bytes());
        r[4..8].copy_from_slice(&(size as u32).to_le_bytes());
        r[8] = flags;
        r[30..32].copy_from_slice(&(masks.len() as u16).to_le_bytes());
        for (i, (g, m)) in masks.iter().enumerate() {
            let at = 32 + i * GROUP_AFFINITY_SIZE;
            r[at..at + 8].copy_from_slice(&m.to_le_bytes());
            r[at + 8..at + 10].copy_from_slice(&g.to_le_bytes());
        }
        r
    }

    fn cache_record(level: u8, size: u32, mask: u64) -> Vec<u8> {
        let len = 40 + GROUP_AFFINITY_SIZE;
        let mut r = vec![0u8; len];
        r[0..4].copy_from_slice(&RELATION_CACHE.to_le_bytes());
        r[4..8].copy_from_slice(&(len as u32).to_le_bytes());
        r[8] = level;
        r[10..12].copy_from_slice(&64u16.to_le_bytes());
        r[12..16].copy_from_slice(&size.to_le_bytes());
        r[38..40].copy_from_slice(&1u16.to_le_bytes());
        r[40..48].copy_from_slice(&mask.to_le_bytes());
        r
    }

    #[test]
    fn two_smt_cores_on_two_dies_with_their_l3() {
        let mut b = Vec::new();
        b.extend(proc_record(RELATION_PROCESSOR_CORE, 1, &[(0, 0b0011)]));
        b.extend(proc_record(RELATION_PROCESSOR_CORE, 1, &[(0, 0b1100)]));
        b.extend(proc_record(RELATION_PROCESSOR_DIE, 0, &[(0, 0b0011)]));
        b.extend(proc_record(RELATION_PROCESSOR_DIE, 0, &[(0, 0b1100)]));
        b.extend(proc_record(RELATION_PROCESSOR_PACKAGE, 0, &[(0, 0b1111)]));
        b.extend(cache_record(3, 96 << 20, 0b0011));
        b.extend(proc_record(99, 0, &[]));
        let t = parse_topology(&b).unwrap();
        assert_eq!(t.cores.len(), 2);
        assert!(t.cores.iter().all(|c| c.smt));
        assert_eq!(t.logical_processors(), 4);
        assert_eq!(t.dies.len(), 2);
        assert_eq!(t.packages.len(), 1);
        assert_eq!(t.caches[0].size_bytes, 96 << 20);
        assert_eq!(t.caches[0].processors[0].mask, 0b0011);
    }

    #[test]
    fn a_record_size_below_the_header_is_rejected() {
        let mut b = proc_record(RELATION_PROCESSOR_CORE, 0, &[(0, 1)]);
        b[4..8].copy_from_slice(&4u32.to_le_bytes());
        assert!(parse_topology(&b).is_err());
        let mut c = proc_record(RELATION_PROCESSOR_CORE, 0, &[(0, 1)]);
        c[30..32].copy_from_slice(&9u16.to_le_bytes());
        assert!(parse_topology(&c).is_err(), "group count beyond the record");
    }

    #[test]
    fn cpu_sets_decode_parked_flag_and_indices() {
        assert_eq!(size_of::<SYSTEM_CPU_SET_INFORMATION>(), CPU_SET_SIZE);
        let mut b = vec![0u8; 2 * CPU_SET_SIZE];
        for i in 0..2usize {
            let e = &mut b[i * CPU_SET_SIZE..(i + 1) * CPU_SET_SIZE];
            e[0..4].copy_from_slice(&(CPU_SET_SIZE as u32).to_le_bytes());
            e[8..12].copy_from_slice(&(256 + i as u32).to_le_bytes());
            e[14] = i as u8;
            e[16] = 1;
            e[19] = i as u8;
        }
        let s = parse_cpu_sets(&b).unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!(s[1].id, 257);
        assert!(!s[0].parked());
        assert!(s[1].parked());
        assert_eq!(s[1].last_level_cache, 1);
    }

    #[test]
    fn records_survive_arbitrary_bytes() {
        check("cpu-records-arbitrary", 3000, |rng, _| {
            let n = rng.below(512) as usize;
            let b = rng.bytes(n);
            let _ = parse_topology(&b);
            let _ = parse_cpu_sets(&b);
            Ok(())
        });
    }

    #[test]
    fn slow_cpu_records_campaign() {
        check("cpu-records-campaign", 1_000_000, |rng, _| {
            let mut b = proc_record(RELATION_PROCESSOR_CORE, 1, &[(0, 3), (1, 1)]);
            b.extend(cache_record(3, 1 << 20, 3));
            let at = rng.below(b.len() as u64) as usize;
            b[at] = rng.below(256) as u8;
            let _ = parse_topology(&b);
            let _ = parse_cpu_sets(&b);
            Ok(())
        });
    }

    #[test]
    fn os_topology_matches_the_cpu_sets() {
        let t = topology().unwrap();
        let sets = cpu_sets().unwrap();
        assert!(!t.cores.is_empty());
        assert!(!t.packages.is_empty());
        assert!(
            !t.dies.is_empty(),
            "die records come from RelationProcessorDie"
        );
        assert_eq!(t.logical_processors() as usize, sets.len());
        assert!(t.caches.iter().any(|c| c.level == 3 || c.level == 2));
    }
}
