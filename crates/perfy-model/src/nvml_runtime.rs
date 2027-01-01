//! The NVIDIA runtime's file name and the dates of its version range, recorded once (BC-72, as `amd_runtime`): the
//! agent's loader (`perfy_gpu_nvidia::pins`, which re-exports them), the window's local check (HR-5) and the list of
//! the built-in facts that end (`perfy_analyze::advice::fact_dates`) read the same values. Data only.

/// The NVML library's file name in System32 (DCH drivers).
pub const NVML_DLL: &str = "nvml.dll";
/// Review date of the version range `perfy_gpu_nvidia::pins::RANGE` (2026-10-10, CP.1), UTC Unix seconds.
pub const RANGE_REVIEWED: i64 = 1_791_590_400;
/// End of the version range: 2027-10-10 00:00 UTC.
pub const RANGE_ENDS: i64 = 1_823_126_400;
