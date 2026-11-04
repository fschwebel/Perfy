//! D3DKMT adapter enumeration and queries (docs/design/sensors.md sections 5.1 and 5.3): adapter type,
//! physical device IDs, PnP key, performance data, WDDM 2.7 caps, segment sizes and statistics.
//!
//! dxgkrnl validates exact buffer sizes, so each query passes the `windows-sys` structure whose size
//! is asserted below (for example `D3DKMT_ADAPTER_PERFDATA`: 64 bytes, measured at planning).

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::bytes::wide_until_nul;
use crate::error::{Error, Result};
use windows_sys::Wdk::Graphics::Direct3D::{
    D3DKMT_ADAPTER_PERFDATA, D3DKMT_ADAPTERINFO, D3DKMT_ADAPTERREGISTRYINFO, D3DKMT_CLOSEADAPTER,
    D3DKMT_ENUMADAPTERS2, D3DKMT_PNP_KEY_HARDWARE, D3DKMT_QUERY_DEVICE_IDS,
    D3DKMT_QUERY_PHYSICAL_ADAPTER_PNP_KEY, D3DKMT_QUERYADAPTERINFO, D3DKMT_QUERYSTATISTICS,
    D3DKMT_QUERYSTATISTICS_ADAPTER, D3DKMT_QUERYSTATISTICS_QUERY_SEGMENT,
    D3DKMT_QUERYSTATISTICS_SEGMENT, D3DKMT_SEGMENTGROUPSIZEINFO, D3DKMT_SEGMENTSIZEINFO,
    D3DKMTCloseAdapter, D3DKMTEnumAdapters2, D3DKMTQueryAdapterInfo, D3DKMTQueryStatistics,
    KMTQAITYPE_ADAPTERPERFDATA, KMTQAITYPE_ADAPTERREGISTRYINFO, KMTQAITYPE_ADAPTERTYPE,
    KMTQAITYPE_GETSEGMENTGROUPSIZE, KMTQAITYPE_GETSEGMENTSIZE, KMTQAITYPE_PHYSICALADAPTERDEVICEIDS,
    KMTQAITYPE_PHYSICALADAPTERPNPKEY, KMTQAITYPE_WDDM_2_7_CAPS,
};
use windows_sys::Win32::Foundation::{LUID, STATUS_BUFFER_TOO_SMALL};

const _: () = assert!(size_of::<D3DKMT_ADAPTER_PERFDATA>() == 64);
const _: () = assert!(size_of::<D3DKMT_QUERY_DEVICE_IDS>() == 28);
const _: () = assert!(size_of::<D3DKMT_SEGMENTSIZEINFO>() == 24);
const _: () = assert!(size_of::<D3DKMT_SEGMENTGROUPSIZEINFO>() == 56);

/// Most adapters accepted from one enumeration.
const MAX_ADAPTERS: u32 = 64;
/// Longest PnP key read, in UTF-16 code units.
const PNP_KEY_UNITS: u32 = 1024;

/// `D3DKMT_ADAPTERTYPE` bits: d3dkmthk.h lines 2128-2167 of the Windows SDK 10.0.26100.0 (read 2026-10-31 and
/// 2026-11-01; MSVC allocates the `UINT` bit-fields from the lowest bit). The WDDM version that defines each bit
/// is noted; bits 14 to 31 are reserved.
pub mod adapter_type {
    /// WDDM 1.2.
    pub const RENDER_SUPPORTED: u32 = 1 << 0;
    /// WDDM 1.2.
    pub const DISPLAY_SUPPORTED: u32 = 1 << 1;
    /// WDDM 1.2: the Microsoft Basic Render Driver.
    pub const SOFTWARE_DEVICE: u32 = 1 << 2;
    /// WDDM 1.2.
    pub const POST_DEVICE: u32 = 1 << 3;
    /// WDDM 1.3: the discrete GPU of a hybrid (switchable) laptop.
    pub const HYBRID_DISCRETE: u32 = 1 << 4;
    /// WDDM 1.3: the integrated GPU of a hybrid laptop.
    pub const HYBRID_INTEGRATED: u32 = 1 << 5;
    /// WDDM 1.3: an indirect-display device (a virtual monitor).
    pub const INDIRECT_DISPLAY_DEVICE: u32 = 1 << 6;
    /// WDDM 2.3.
    pub const PARAVIRTUALIZED: u32 = 1 << 7;
    /// WDDM 2.3.
    pub const ACG_SUPPORTED: u32 = 1 << 8;
    /// WDDM 2.3.
    pub const SUPPORT_SET_TIMINGS_FROM_VIDPN: u32 = 1 << 9;
    /// WDDM 2.3.
    pub const DETACHABLE: u32 = 1 << 10;
    /// WDDM 2.6: a compute-only (MCDM) adapter, such as an NPU.
    pub const COMPUTE_ONLY: u32 = 1 << 11;
    /// WDDM 2.6.
    pub const PROTOTYPE: u32 = 1 << 12;
    /// WDDM 2.9 (set on both GPUs of this desktop, so it does not tell a hybrid laptop).
    pub const RUNTIME_POWER_MANAGEMENT: u32 = 1 << 13;
    /// The defined bits (0 to 13).
    pub const KNOWN: u32 = (1 << 14) - 1;

    /// Short names of the defined bits, lowest first, for diagnostics (`doctor`, the probe).
    pub const NAMES: [(u32, &str); 14] = [
        (RENDER_SUPPORTED, "render"),
        (DISPLAY_SUPPORTED, "display"),
        (SOFTWARE_DEVICE, "software"),
        (POST_DEVICE, "post"),
        (HYBRID_DISCRETE, "hybrid-discrete"),
        (HYBRID_INTEGRATED, "hybrid-integrated"),
        (INDIRECT_DISPLAY_DEVICE, "indirect-display"),
        (PARAVIRTUALIZED, "paravirtualized"),
        (ACG_SUPPORTED, "acg"),
        (SUPPORT_SET_TIMINGS_FROM_VIDPN, "set-timings"),
        (DETACHABLE, "detachable"),
        (COMPUTE_ONLY, "compute-only"),
        (PROTOTYPE, "prototype"),
        (RUNTIME_POWER_MANAGEMENT, "runtime-pm"),
    ];

    /// The names of the defined bits set in `flags`, lowest first (reserved bits are not named).
    pub fn names(flags: u32) -> Vec<&'static str> {
        NAMES
            .iter()
            .filter(|(bit, _)| flags & bit != 0)
            .map(|(_, name)| *name)
            .collect()
    }
}

/// What an adapter is, from its `D3DKMT_ADAPTERTYPE` bits ([`classify`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AdapterClass {
    /// Render-capable hardware: the only class Perfy treats as a GPU.
    Gpu,
    /// A compute-only (MCDM) adapter: an NPU or another accelerator (ComputeOnly), whatever RenderSupported says.
    Compute,
    /// A software device (the Microsoft Basic Render Driver, 0x105).
    Software,
    /// An indirect-display device (a virtual monitor, 0x342), which aliases a real GPU's data.
    IndirectDisplay,
    /// No render and no compute bit: a display-only adapter.
    DisplayOnly,
}

impl AdapterClass {
    /// Stable short name, for diagnostics.
    pub fn name(self) -> &'static str {
        match self {
            AdapterClass::Gpu => "gpu",
            AdapterClass::Compute => "compute",
            AdapterClass::Software => "software",
            AdapterClass::IndirectDisplay => "indirect_display",
            AdapterClass::DisplayOnly => "display_only",
        }
    }
}

/// The class of an adapter from its type bits, rules checked in order: SoftwareDevice gives
/// [`AdapterClass::Software`], IndirectDisplayDevice [`AdapterClass::IndirectDisplay`], ComputeOnly
/// [`AdapterClass::Compute`], RenderSupported [`AdapterClass::Gpu`], anything else [`AdapterClass::DisplayOnly`].
/// The one place that reads the bits deciding whether an adapter is a GPU (BC-2660).
pub fn classify(flags: u32) -> AdapterClass {
    use adapter_type::*;
    if flags & SOFTWARE_DEVICE != 0 {
        AdapterClass::Software
    } else if flags & INDIRECT_DISPLAY_DEVICE != 0 {
        AdapterClass::IndirectDisplay
    } else if flags & COMPUTE_ONLY != 0 {
        AdapterClass::Compute
    } else if flags & RENDER_SUPPORTED != 0 {
        AdapterClass::Gpu
    } else {
        AdapterClass::DisplayOnly
    }
}

/// Perfy's adapter filter (sensors.md section 5.1): [`classify`] gives [`AdapterClass::Gpu`], that is
/// render-capable hardware that is neither a software device (Microsoft Basic Render Driver, 0x105) nor an
/// indirect-display device (virtual monitors, 0x342), which alias a real GPU's data, nor a compute-only adapter
/// (an NPU, whatever RenderSupported says; BC-2660). A compute-only GPU in MCDM mode that is a PCI display
/// controller (base class 0x03, [`crate::pci::base_class`]) is the collector's exception to make (NPU-EXCLUDE
/// placement).
pub fn is_hardware_render(flags: u32) -> bool {
    classify(flags) == AdapterClass::Gpu
}

/// The PnP instance id (`PCI\VEN_...\<instance>`) inside a device-key registry path: the three
/// components after `\Enum\` (enumerator, device id, instance id; the marker is found ignoring case).
/// The hardware PnP key of an adapter is the `Device Parameters` subkey of the device key
/// (`...\Enum\PCI\VEN_...\<instance>\Device Parameters`, measured), so components after the third
/// are dropped. A key that is already an instance id is cut the same way. Returns `""` when fewer
/// than three non-empty components are present.
pub fn instance_id_from_key(key: &str) -> &str {
    const MARK: &str = r"\enum\";
    let lower = key.to_ascii_lowercase();
    let rest = match lower.find(MARK) {
        Some(i) => i
            .checked_add(MARK.len())
            .and_then(|start| key.get(start..))
            .unwrap_or(""),
        None if !key.starts_with('\\') => key,
        None => "",
    };
    let mut end = 0usize;
    let mut parts = rest.split('\\');
    for n in 0..3 {
        match parts.next() {
            Some(p) if !p.is_empty() => {
                end = end
                    .saturating_add(p.len())
                    .saturating_add(usize::from(n > 0));
            }
            _ => return "",
        }
    }
    rest.get(..end).unwrap_or("")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceIds {
    pub vendor: u32,
    pub device: u32,
    pub subsystem_vendor: u32,
    pub subsystem: u32,
    pub revision: u32,
    pub bus_type: u32,
}

/// `D3DKMT_ADAPTER_PERFDATA`, as returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PerfData {
    pub memory_frequency: u64,
    pub max_memory_frequency: u64,
    pub memory_bandwidth: u64,
    pub pcie_bandwidth: u64,
    pub fan_rpm: u32,
    pub power: u32,
    /// Tenths of a degree Celsius.
    pub temperature_deci_c: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SegmentSizes {
    pub dedicated_video: u64,
    pub dedicated_system: u64,
    pub shared_system: u64,
}

/// `D3DKMT_SEGMENTGROUPSIZEINFO` budgets in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SegmentGroupSizes {
    pub local: u64,
    pub non_local: u64,
    pub non_budget: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdapterStatistics {
    pub segments: u32,
    pub nodes: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SegmentStatistics {
    pub commit_limit: u64,
    pub bytes_committed: u64,
    pub bytes_resident: u64,
    pub total_bytes_evicted: u64,
    pub aperture: bool,
}

/// One open adapter handle from `D3DKMTEnumAdapters2`; closed on drop.
pub struct Adapter {
    handle: u32,
    pub luid: LUID,
    pub sources: u32,
}

impl Adapter {
    /// LUID as one 64-bit join key (per boot only, never a stored identity).
    pub fn luid_u64(&self) -> u64 {
        (u64::from(self.luid.HighPart.cast_unsigned()) << 32) | u64::from(self.luid.LowPart)
    }

    /// Runs one `D3DKMTQueryAdapterInfo` into `data`.
    ///
    /// `T` must be a plain `#[repr(C)]` structure from `windows-sys` (or an integer) for which every bit
    /// pattern is valid; the callers below pass only such types.
    fn query<T>(&self, kind: i32, api_what: &'static str, data: &mut T) -> Result<()> {
        let mut q = D3DKMT_QUERYADAPTERINFO {
            hAdapter: self.handle,
            Type: kind,
            pPrivateDriverData: std::ptr::from_mut(data).cast(),
            PrivateDriverDataSize: u32::try_from(size_of::<T>()).map_err(|_| Error::TooLarge {
                api: api_what,
                needed: size_of::<T>(),
            })?,
        };
        // SAFETY: `q` points at `data`, writable for exactly `size_of::<T>()` bytes and alive during the
        // call; T is plain old data (see above), so any bytes the kernel writes form a valid value.
        let status = unsafe { D3DKMTQueryAdapterInfo(&mut q) };
        if status < 0 {
            return Err(Error::nt(api_what, status));
        }
        Ok(())
    }

    /// Raw `D3DKMT_ADAPTERTYPE` bits (see [`adapter_type`]).
    pub fn adapter_type(&self) -> Result<u32> {
        let mut v = 0u32;
        self.query(
            KMTQAITYPE_ADAPTERTYPE,
            "D3DKMTQueryAdapterInfo(ADAPTERTYPE)",
            &mut v,
        )?;
        Ok(v)
    }

    pub fn device_ids(&self, physical: u32) -> Result<DeviceIds> {
        let mut q = D3DKMT_QUERY_DEVICE_IDS {
            PhysicalAdapterIndex: physical,
            ..Default::default()
        };
        self.query(
            KMTQAITYPE_PHYSICALADAPTERDEVICEIDS,
            "D3DKMTQueryAdapterInfo(PHYSICALADAPTERDEVICEIDS)",
            &mut q,
        )?;
        let d = q.DeviceIds;
        Ok(DeviceIds {
            vendor: d.VendorID,
            device: d.DeviceID,
            subsystem_vendor: d.SubVendorID,
            subsystem: d.SubSystemID,
            revision: d.RevisionID,
            bus_type: d.BusType,
        })
    }

    /// PnP key of the physical adapter. With `D3DKMT_PNP_KEY_HARDWARE` this is the registry path of the
    /// device key (`\REGISTRY\MACHINE\SYSTEM\<control set>\Enum\PCI\VEN_...\<instance>`, measured
    /// at M0b.2); [`instance_id_from_key`] extracts the PnP instance id, the stable GPU identity.
    pub fn pnp_key(&self, physical: u32) -> Result<String> {
        let mut units = vec![0u16; PNP_KEY_UNITS as usize];
        let mut cch = PNP_KEY_UNITS;
        let mut q = D3DKMT_QUERY_PHYSICAL_ADAPTER_PNP_KEY {
            PhysicalAdapterIndex: physical,
            PnPKeyType: D3DKMT_PNP_KEY_HARDWARE,
            pDest: units.as_mut_ptr(),
            pCchDest: &mut cch,
        };
        self.query(
            KMTQAITYPE_PHYSICALADAPTERPNPKEY,
            "D3DKMTQueryAdapterInfo(PHYSICALADAPTERPNPKEY)",
            &mut q,
        )?;
        Ok(wide_until_nul(&units))
    }

    pub fn perf_data(&self, physical: u32) -> Result<PerfData> {
        let mut p = D3DKMT_ADAPTER_PERFDATA {
            PhysicalAdapterIndex: physical,
            ..Default::default()
        };
        self.query(
            KMTQAITYPE_ADAPTERPERFDATA,
            "D3DKMTQueryAdapterInfo(ADAPTERPERFDATA)",
            &mut p,
        )?;
        Ok(PerfData {
            memory_frequency: p.MemoryFrequency,
            max_memory_frequency: p.MaxMemoryFrequency,
            memory_bandwidth: p.MemoryBandwidth,
            pcie_bandwidth: p.PCIEBandwidth,
            fan_rpm: p.FanRPM,
            power: p.Power,
            temperature_deci_c: p.Temperature,
        })
    }

    /// The adapter's name as its driver registers it (`D3DKMT_ADAPTERREGISTRYINFO::AdapterString`, the
    /// `HardwareInformation.AdapterString` value, for example `AMD Radeon RX 9070`), UIR-23. The BIOS, DAC and
    /// chip strings of the same structure are not returned.
    pub fn adapter_name(&self) -> Result<String> {
        let mut info = D3DKMT_ADAPTERREGISTRYINFO::default();
        self.query(
            KMTQAITYPE_ADAPTERREGISTRYINFO,
            "D3DKMTQueryAdapterInfo(ADAPTERREGISTRYINFO)",
            &mut info,
        )?;
        Ok(wide_until_nul(&info.AdapterString))
    }

    /// Raw `D3DKMT_WDDM_2_7_CAPS` bits: bit 0 HwSchSupported, bit 1 HwSchEnabled,
    /// bit 2 HwSchEnabledByDefault, bit 3 IndependentVidPnVSyncControl.
    pub fn wddm_2_7_caps(&self) -> Result<u32> {
        let mut v = 0u32;
        self.query(
            KMTQAITYPE_WDDM_2_7_CAPS,
            "D3DKMTQueryAdapterInfo(WDDM_2_7_CAPS)",
            &mut v,
        )?;
        Ok(v)
    }

    /// The memory budget of each segment group of physical adapter `physical`
    /// (`KMTQAITYPE_GETSEGMENTGROUPSIZE`). A UMA adapter (integrated GPU) has no non-local group: all its
    /// memory is local (the DXGI rule for `DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL`; measured here: 0 on the
    /// integrated GPU, the shared system memory on the discrete one).
    pub fn segment_group_sizes(&self, physical: u32) -> Result<SegmentGroupSizes> {
        let mut s = D3DKMT_SEGMENTGROUPSIZEINFO {
            PhysicalAdapterIndex: physical,
            ..Default::default()
        };
        self.query(
            KMTQAITYPE_GETSEGMENTGROUPSIZE,
            "D3DKMTQueryAdapterInfo(GETSEGMENTGROUPSIZE)",
            &mut s,
        )?;
        Ok(SegmentGroupSizes {
            local: s.LocalMemory,
            non_local: s.NonLocalMemory,
            non_budget: s.NonBudgetMemory,
        })
    }

    pub fn segment_sizes(&self) -> Result<SegmentSizes> {
        let mut s = D3DKMT_SEGMENTSIZEINFO::default();
        self.query(
            KMTQAITYPE_GETSEGMENTSIZE,
            "D3DKMTQueryAdapterInfo(GETSEGMENTSIZE)",
            &mut s,
        )?;
        Ok(SegmentSizes {
            dedicated_video: s.DedicatedVideoMemorySize,
            dedicated_system: s.DedicatedSystemMemorySize,
            shared_system: s.SharedSystemMemorySize,
        })
    }

    fn statistics_raw(&self, mut q: D3DKMT_QUERYSTATISTICS) -> Result<D3DKMT_QUERYSTATISTICS> {
        q.AdapterLuid = self.luid;
        // SAFETY: `q` is a fully initialised D3DKMT_QUERYSTATISTICS (zeroed, then typed) that the kernel
        // fills in place, so the pointer comes from a mutable borrow of `q`: windows-sys declares the
        // parameter `*const`, and writing through a pointer derived from `&q` would be undefined behaviour
        // (SG1-F11, BC-25). No process handle is passed.
        let status = unsafe { D3DKMTQueryStatistics(std::ptr::from_mut(&mut q).cast_const()) };
        if status < 0 {
            return Err(Error::nt("D3DKMTQueryStatistics", status));
        }
        Ok(q)
    }

    pub fn statistics(&self) -> Result<AdapterStatistics> {
        let q = self.statistics_raw(D3DKMT_QUERYSTATISTICS {
            Type: D3DKMT_QUERYSTATISTICS_ADAPTER,
            ..Default::default()
        })?;
        // SAFETY: for an ADAPTER query the kernel fills `AdapterInformation`; the union holds plain
        // integers only, so reading it is valid whatever was written.
        let info = unsafe { q.QueryResult.AdapterInformation };
        Ok(AdapterStatistics {
            segments: info.NbSegments,
            nodes: info.NodeCount,
        })
    }

    pub fn segment_statistics(&self, segment: u32) -> Result<SegmentStatistics> {
        let mut q = D3DKMT_QUERYSTATISTICS {
            Type: D3DKMT_QUERYSTATISTICS_SEGMENT,
            ..Default::default()
        };
        q.Anonymous.QuerySegment = D3DKMT_QUERYSTATISTICS_QUERY_SEGMENT { SegmentId: segment };
        let q = self.statistics_raw(q)?;
        // SAFETY: for a SEGMENT query the kernel fills `SegmentInformation`; the union holds plain
        // integers only, so reading it is valid whatever was written.
        let s = unsafe { q.QueryResult.SegmentInformation };
        Ok(SegmentStatistics {
            commit_limit: s.CommitLimit,
            bytes_committed: s.BytesCommitted,
            bytes_resident: s.BytesResident,
            total_bytes_evicted: s.Memory.TotalBytesEvicted,
            aperture: s.Aperture != 0,
        })
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        let close = D3DKMT_CLOSEADAPTER {
            hAdapter: self.handle,
        };
        // SAFETY: the handle came from D3DKMTEnumAdapters2 and is closed exactly once.
        unsafe { D3DKMTCloseAdapter(&close) };
    }
}

/// Every adapter, including software, indirect-display and compute-only ones (filter with
/// [`is_hardware_render`], or [`classify`] each one).
pub fn adapters() -> Result<Vec<Adapter>> {
    let mut e = D3DKMT_ENUMADAPTERS2::default();
    // SAFETY: a null adapter array asks only for the count.
    let status = unsafe { D3DKMTEnumAdapters2(&mut e) };
    if status < 0 {
        return Err(Error::nt("D3DKMTEnumAdapters2", status));
    }
    for _ in 0..3 {
        let n = e.NumAdapters.min(MAX_ADAPTERS);
        let mut infos = vec![D3DKMT_ADAPTERINFO::default(); n as usize];
        e.NumAdapters = n;
        e.pAdapters = infos.as_mut_ptr();
        // SAFETY: `pAdapters` points at `n` writable D3DKMT_ADAPTERINFO entries that outlive the call.
        let status = unsafe { D3DKMTEnumAdapters2(&mut e) };
        if status == STATUS_BUFFER_TOO_SMALL && n < MAX_ADAPTERS {
            e.pAdapters = std::ptr::null_mut();
            continue;
        }
        if status < 0 {
            return Err(Error::nt("D3DKMTEnumAdapters2", status));
        }
        infos.truncate(e.NumAdapters.min(n) as usize);
        return Ok(infos
            .into_iter()
            .map(|i| Adapter {
                handle: i.hAdapter,
                luid: i.AdapterLuid,
                sources: i.NumOfSources,
            })
            .collect());
    }
    Err(Error::Malformed {
        api: "D3DKMTEnumAdapters2",
        what: "the adapter count kept growing",
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Regression (SG1-F11, BC-25): the kernel writes the structures of these three calls, and
    /// windows-sys declares `D3DKMTQueryStatistics`'s parameter `*const`, so `&q` compiles; each call must
    /// pass a pointer from a mutable borrow (`&mut q` or `std::ptr::from_mut`), never `&q` or `from_ref`
    /// (writing through a shared borrow is undefined behaviour). The scan reads this file's own source.
    #[test]
    fn kernel_written_d3dkmt_structures_are_passed_from_mutable_borrows() {
        let src = include_str!("d3dkmt.rs");
        let mut mutable = 0;
        for api in [
            "D3DKMTQueryStatistics(",
            "D3DKMTEnumAdapters2(",
            "D3DKMTQueryAdapterInfo(",
        ] {
            for (at, _) in src.match_indices(api) {
                let arg = src.get(at + api.len()..).unwrap_or_default();
                if arg.starts_with("&mut ") || arg.starts_with("std::ptr::from_mut(&mut ") {
                    mutable += 1;
                } else {
                    let first = arg.split(')').next().unwrap_or_default();
                    assert!(
                        !arg.starts_with('&') && !first.contains("from_ref"),
                        "{api} is passed a shared borrow"
                    );
                }
            }
        }
        assert_eq!(mutable, 4, "every kernel-written call site was found");
    }

    #[test]
    fn instance_id_is_the_part_after_enum() {
        let key = r"\REGISTRY\MACHINE\SYSTEM\ControlSet001\Enum\PCI\VEN_1002&DEV_7550\6&1&0&0";
        assert_eq!(instance_id_from_key(key), r"PCI\VEN_1002&DEV_7550\6&1&0&0");
        assert_eq!(
            instance_id_from_key(r"PCI\VEN_1&DEV_2\x"),
            r"PCI\VEN_1&DEV_2\x"
        );
        assert_eq!(instance_id_from_key(r"\REGISTRY\nothing"), "");
    }

    /// Regression (BC-04): the hardware PnP key is the `Device Parameters` subkey of the device key;
    /// the GPU entity used to keep that suffix (`gpu/PCI\VEN_...\<instance>\DEVICE%20PARAMETERS`).
    #[test]
    fn instance_id_drops_the_device_parameters_subkey() {
        let key = r"\REGISTRY\MACHINE\SYSTEM\ControlSet001\Enum\PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_C0\4&1&0&0\Device Parameters";
        assert_eq!(
            instance_id_from_key(key),
            r"PCI\VEN_1002&DEV_7550&SUBSYS_00000000&REV_C0\4&1&0&0"
        );
        assert_eq!(
            instance_id_from_key(r"pci\ven_1&dev_2\x\Device Parameters\more"),
            r"pci\ven_1&dev_2\x"
        );
    }

    #[test]
    fn instance_id_needs_three_non_empty_components() {
        for key in [
            r"\REGISTRY\X\Enum\PCI\VEN_1&DEV_2",
            r"\REGISTRY\X\Enum\PCI\\x",
            r"\REGISTRY\X\Enum\",
            r"PCI\VEN_1&DEV_2\",
            "",
        ] {
            assert_eq!(instance_id_from_key(key), "", "{key}");
        }
    }

    #[test]
    fn filter_drops_software_and_indirect_display_adapters() {
        assert!(!is_hardware_render(0x105), "Microsoft Basic Render Driver");
        assert!(
            !is_hardware_render(0x342),
            "indirect-display virtual monitor"
        );
        assert!(is_hardware_render(0x3));
        assert!(!is_hardware_render(0x2), "display-only");
        assert!(
            !is_hardware_render(0x801),
            "compute-only with RenderSupported"
        );
        assert!(!is_hardware_render(0x2901), "an NPU's likely flags");
    }

    /// Regression (BC-2660): the filter read bits 0, 2 and 6 only, so a compute-only (MCDM) adapter such as an NPU
    /// that also sets RenderSupported passed it and became a GPU in every GPU path.
    #[test]
    fn a_compute_only_adapter_is_not_a_hardware_render_gpu() {
        for flags in [0x800, 0x801, 0x811, 0x2901, 0x2903] {
            assert!(!is_hardware_render(flags), "{flags:#x}");
        }
    }

    /// The masks are the header's bit positions (d3dkmthk.h 2128-2167), and each class follows the rules in order.
    #[test]
    fn classify_follows_the_header_bits() {
        use adapter_type::*;
        let bits = [
            RENDER_SUPPORTED,
            DISPLAY_SUPPORTED,
            SOFTWARE_DEVICE,
            POST_DEVICE,
            HYBRID_DISCRETE,
            HYBRID_INTEGRATED,
            INDIRECT_DISPLAY_DEVICE,
            PARAVIRTUALIZED,
            ACG_SUPPORTED,
            SUPPORT_SET_TIMINGS_FROM_VIDPN,
            DETACHABLE,
            COMPUTE_ONLY,
            PROTOTYPE,
            RUNTIME_POWER_MANAGEMENT,
        ];
        for (n, bit) in bits.into_iter().enumerate() {
            assert_eq!(bit, 1 << n, "bit {n}");
            assert_eq!(NAMES.get(n).map(|e| e.0), Some(bit), "name of bit {n}");
        }
        assert_eq!(KNOWN, 0x3FFF);
        use AdapterClass::*;
        for (flags, class) in [
            (0x230B, Gpu),            // this desktop's RX 9070
            (0x2303, Gpu),            // its integrated GPU
            (0x2323, Gpu),            // a hybrid laptop's integrated GPU
            (0x2311, Gpu),            // a hybrid laptop's discrete GPU without display (mux-less)
            (0x105, Software),        // Microsoft Basic Render Driver
            (0x342, IndirectDisplay), // Meta Virtual Monitor
            (0x2, DisplayOnly),
            (0, DisplayOnly),
            (0x800, Compute),
            (0x801, Compute),
            (0x2901, Compute),
            (0x2903, Compute),
            (0x811, Compute),
            (0x805, Software),        // the software bit first
            (0x841, IndirectDisplay), // the indirect-display bit before compute-only
            (u32::MAX, Software),
        ] {
            assert_eq!(classify(flags), class, "{flags:#x}");
        }
        assert_eq!(
            names(0x2901),
            ["render", "acg", "compute-only", "runtime-pm"]
        );
        assert!(names(!KNOWN).is_empty(), "reserved bits are not named");
        assert_eq!(Compute.name(), "compute");
    }

    /// This desktop: the RX 9070 (1002:7550) is a GPU-class adapter, every GPU-class adapter is one of its two AMD
    /// GPUs (the integrated GPU, 1002:13C0, is listed only while it is enabled; on 2026-11-01 it was not), and no
    /// adapter is compute-only.
    #[test]
    fn hw_this_desktop_has_its_amd_gpus_and_no_compute_adapter() {
        let mut gpus = Vec::new();
        for a in adapters().unwrap() {
            let class = classify(a.adapter_type().unwrap());
            assert_ne!(class, AdapterClass::Compute);
            if class == AdapterClass::Gpu {
                let ids = a.device_ids(0).unwrap();
                gpus.push((ids.vendor, ids.device));
            }
        }
        assert!(gpus.contains(&(0x1002, 0x7550)), "{gpus:x?}");
        assert!(
            gpus.iter()
                .all(|&(v, d)| v == 0x1002 && (d == 0x7550 || d == 0x13C0)),
            "{gpus:x?}"
        );
    }

    /// Valid on any Windows 11 PC: every adapter's type bits are readable, and some adapter renders (a GPU, or
    /// the Microsoft Basic Render Driver).
    #[test]
    fn os_every_adapter_has_a_class() {
        let classes: Vec<AdapterClass> = adapters()
            .unwrap()
            .iter()
            .map(|a| classify(a.adapter_type().unwrap()))
            .collect();
        assert!(
            classes
                .iter()
                .any(|c| matches!(c, AdapterClass::Gpu | AdapterClass::Software)),
            "{classes:?}"
        );
    }

    #[test]
    fn os_enumeration_lists_the_basic_render_driver_or_a_gpu() {
        let list = adapters().unwrap();
        assert!(!list.is_empty());
        for a in &list {
            let flags = a.adapter_type().unwrap();
            if is_hardware_render(flags) {
                let ids = a.device_ids(0).unwrap();
                assert_ne!(ids.vendor, 0);
                let key = a.pnp_key(0).unwrap();
                let id = instance_id_from_key(&key);
                assert!(id.starts_with(r"PCI\"), "PCI instance id");
                assert_eq!(
                    id.split('\\').count(),
                    3,
                    "enumerator, device id, instance id"
                );
                let st = a.statistics().unwrap();
                assert!(st.segments > 0 && st.nodes > 0);
                assert!(a.segment_statistics(0).is_ok());
                let groups = a.segment_group_sizes(0).unwrap();
                assert!(groups.local > 0, "every adapter has a local budget");
                let name = a.adapter_name().unwrap();
                assert!(!name.trim().is_empty(), "a hardware adapter has a name");
            }
        }
    }
}
