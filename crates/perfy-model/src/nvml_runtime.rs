//! The NVIDIA runtime's file name, recorded once (BC-72, as `amd_runtime`): the agent's loader
//! (`perfy_gpu_nvidia::pins`, which re-exports it) and the window's local check (HR-5) read the same name. Data
//! only.

/// The NVML library's file name in System32 (DCH drivers).
pub const NVML_DLL: &str = "nvml.dll";
