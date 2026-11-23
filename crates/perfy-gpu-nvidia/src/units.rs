//! The values Perfy reads per NVIDIA GPU and their conversion from NVML units to SI (CP.1).

/// One value read per GPU (each is optional: GeForce has "limited support", any call may answer NOT_SUPPORTED).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Field {
    /// GPU die temperature, °C (`nvmlDeviceGetTemperature`, `NVML_TEMPERATURE_GPU`).
    Temperature,
    /// Board power, W (`nvmlDeviceGetPowerUsage`, mW).
    Power,
    /// Energy since the driver was loaded, J (`nvmlDeviceGetTotalEnergyConsumption`, mJ).
    Energy,
    /// Graphics clock, Hz (`nvmlDeviceGetClockInfo`, MHz).
    GraphicsClock,
    /// Memory clock, Hz (`nvmlDeviceGetClockInfo`, MHz).
    MemoryClock,
    /// Intended fan speed as a ratio of the maximum, highest fan (`nvmlDeviceGetFanSpeed_v2`, %; may exceed 1).
    FanDuty,
    /// Memory in use, bytes (`nvmlDeviceGetMemoryInfo`).
    MemoryUsed,
    /// Total memory, bytes (`nvmlDeviceGetMemoryInfo`).
    MemoryTotal,
    /// Share of the sample period with a kernel running, ratio (`nvmlDeviceGetUtilizationRates`, %).
    GpuUtilization,
    /// Share of the sample period with device memory being read or written, ratio (same call, %).
    MemoryUtilization,
    /// Performance state, 0 (P0, highest) to 15 (`nvmlDeviceGetPerformanceState`).
    PerformanceState,
    /// Active clock-event (throttle) reasons, a bit mask (`nvmlDeviceGetCurrentClocksEventReasons`).
    ClockEventReasons,
    /// Current PCIe link generation (`nvmlDeviceGetCurrPcieLinkGeneration`).
    PcieGeneration,
    /// Current PCIe link width, lanes (`nvmlDeviceGetCurrPcieLinkWidth`).
    PcieWidth,
    /// PCIe transmit throughput, B/s (`nvmlDeviceGetPcieThroughput`, KB/s over 20 ms).
    PcieTx,
    /// PCIe receive throughput, B/s (same call).
    PcieRx,
    /// Item 411 (G-12): the highest PCIe link generation this card and the system allow
    /// (`nvmlDeviceGetMaxPcieLinkGeneration`: a generation 2 card on a generation 1 bus reports 1).
    PcieGenerationMax,
    /// The widest PCIe link this card and the system allow, lanes (`nvmlDeviceGetMaxPcieLinkWidth`).
    PcieWidthMax,
}

impl Field {
    /// Every field, in read order.
    pub const ALL: [Field; 18] = [
        Field::Temperature,
        Field::Power,
        Field::Energy,
        Field::GraphicsClock,
        Field::MemoryClock,
        Field::FanDuty,
        Field::MemoryUsed,
        Field::MemoryTotal,
        Field::GpuUtilization,
        Field::MemoryUtilization,
        Field::PerformanceState,
        Field::ClockEventReasons,
        Field::PcieGeneration,
        Field::PcieWidth,
        Field::PcieTx,
        Field::PcieRx,
        Field::PcieGenerationMax,
        Field::PcieWidthMax,
    ];

    /// A stable lower-case name (the probe report's keys).
    pub const fn name(self) -> &'static str {
        match self {
            Field::Temperature => "temperature_c",
            Field::Power => "power_w",
            Field::Energy => "energy_j",
            Field::GraphicsClock => "graphics_clock_hz",
            Field::MemoryClock => "memory_clock_hz",
            Field::FanDuty => "fan_duty",
            Field::MemoryUsed => "memory_used_bytes",
            Field::MemoryTotal => "memory_total_bytes",
            Field::GpuUtilization => "gpu_utilization",
            Field::MemoryUtilization => "memory_utilization",
            Field::PerformanceState => "performance_state",
            Field::ClockEventReasons => "clock_event_reasons",
            Field::PcieGeneration => "pcie_generation",
            Field::PcieWidth => "pcie_width",
            Field::PcieTx => "pcie_tx_bytes_per_s",
            Field::PcieRx => "pcie_rx_bytes_per_s",
            Field::PcieGenerationMax => "pcie_generation_max",
            Field::PcieWidthMax => "pcie_width_max",
        }
    }
}

/// Bytes in NVML's "KB" of `nvmlDeviceGetPcieThroughput` *(unverified: the documentation says KB/s; Perfy reads it
/// as KiB/s, like the storage table's B/s resolution, until a real GPU or tester run confirms it, CP.1 M4)*.
pub const PCIE_KB: f64 = 1024.0;

/// The NVML performance-state value meaning "unknown" (`NVML_PSTATE_UNKNOWN`).
pub const PSTATE_UNKNOWN: i64 = 32;

/// The clock-event reason bits documented by NVIDIA (`nvmlClocksEventReason*`, `nvmlClocksThrottleReason*`), with
/// a short name each: what the probe report and the logs show.
pub const CLOCK_EVENT_BITS: [(u64, &str); 9] = [
    (0x001, "gpu_idle"),
    (0x002, "applications_clocks_setting"),
    (0x004, "sw_power_cap"),
    (0x008, "hw_slowdown"),
    (0x010, "sync_boost"),
    (0x020, "sw_thermal_slowdown"),
    (0x040, "hw_thermal_slowdown"),
    (0x080, "hw_power_brake_slowdown"),
    (0x100, "display_clock_setting"),
];

/// The names of the documented bits set in `mask`, then `0x...` for any other bits.
pub fn clock_event_names(mask: u64) -> Vec<String> {
    let mut out: Vec<String> = CLOCK_EVENT_BITS
        .iter()
        .filter(|(bit, _)| mask & bit != 0)
        .map(|(_, name)| (*name).to_owned())
        .collect();
    let known = CLOCK_EVENT_BITS.iter().fold(0u64, |m, (bit, _)| m | bit);
    let other = mask & !known;
    if other != 0 {
        out.push(format!("0x{other:x}"));
    }
    out
}

/// A raw NVML value of `field` in SI units (see [`Field`]); `None` for a value that means "not known" (the unknown
/// performance state). The clock-event mask keeps its low 32 bits (every documented bit; storage keeps values
/// exact up to 2^53).
pub fn to_si(field: Field, raw: u64) -> Option<f64> {
    // NVML values fit in 32 bits except the energy counter and the event mask; f64 keeps integers exact to 2^53.
    let v = raw as f64;
    Some(match field {
        Field::Temperature
        | Field::PcieGeneration
        | Field::PcieWidth
        | Field::PcieGenerationMax
        | Field::PcieWidthMax
        | Field::MemoryUsed
        | Field::MemoryTotal => v,
        Field::Power | Field::Energy => v / 1000.0,
        Field::GraphicsClock | Field::MemoryClock => v * 1e6,
        Field::FanDuty | Field::GpuUtilization | Field::MemoryUtilization => v / 100.0,
        Field::PerformanceState => {
            if raw > 15 {
                return None;
            }
            v
        }
        Field::ClockEventReasons => (raw & 0xFFFF_FFFF) as f64,
        Field::PcieTx | Field::PcieRx => v * PCIE_KB,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvml_units_become_si() {
        assert_eq!(to_si(Field::Temperature, 45), Some(45.0));
        assert_eq!(to_si(Field::Power, 120_500), Some(120.5));
        assert_eq!(to_si(Field::Energy, 123_456_789), Some(123_456.789));
        assert_eq!(to_si(Field::GraphicsClock, 2505), Some(2.505e9));
        assert_eq!(to_si(Field::MemoryClock, 10_501), Some(10.501e9));
        assert_eq!(to_si(Field::FanDuty, 35), Some(0.35));
        assert_eq!(
            to_si(Field::FanDuty, 110),
            Some(1.1),
            "NVML: may exceed 100 %"
        );
        assert_eq!(to_si(Field::GpuUtilization, 97), Some(0.97));
        assert_eq!(to_si(Field::MemoryUtilization, 41), Some(0.41));
        assert_eq!(to_si(Field::MemoryUsed, 2 << 30), Some(2_147_483_648.0));
        assert_eq!(to_si(Field::PcieTx, 12_000), Some(12_288_000.0));
        assert_eq!(to_si(Field::PcieGeneration, 4), Some(4.0));
        assert_eq!(to_si(Field::PcieWidth, 16), Some(16.0));
    }

    #[test]
    fn the_unknown_performance_state_has_no_value() {
        assert_eq!(to_si(Field::PerformanceState, 0), Some(0.0));
        assert_eq!(to_si(Field::PerformanceState, 15), Some(15.0));
        assert_eq!(to_si(Field::PerformanceState, 32), None);
        assert_eq!(to_si(Field::PerformanceState, u64::MAX), None);
    }

    #[test]
    fn the_clock_event_mask_keeps_its_low_32_bits_and_names_its_bits() {
        assert_eq!(to_si(Field::ClockEventReasons, 0x24), Some(36.0));
        assert_eq!(to_si(Field::ClockEventReasons, (1 << 40) | 0x4), Some(4.0));
        assert_eq!(
            clock_event_names(0x25),
            ["gpu_idle", "sw_power_cap", "sw_thermal_slowdown"]
        );
        assert_eq!(clock_event_names(0x1000), ["0x1000"]);
        assert!(clock_event_names(0).is_empty());
    }

    #[test]
    fn field_names_are_unique() {
        for (i, f) in Field::ALL.iter().enumerate() {
            assert!(Field::ALL.iter().skip(i + 1).all(|g| g.name() != f.name()));
        }
    }
}
