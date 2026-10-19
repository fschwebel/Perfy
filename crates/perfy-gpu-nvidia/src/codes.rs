//! NVML return codes (`nvmlReturn_t`) and their mapping to Perfy's reason codes (sensors.md §16).
//!
//! Provenance: the enumerator names and their meanings are from NVIDIA's public NVML API Reference, group "Device
//! Enums" (`docs.nvidia.com/deploy/nvml-api/latest/api/group__nvmlDeviceEnums.html`, last updated 2026-09-09); the
//! numeric values, which the current pages do not print, from the archived R535 reference
//! (`docs.nvidia.com/deploy/archive/R535/nvml-api/group__nvmlDeviceEnumvs.html`) for codes 0-27 and 999. The
//! three codes added after R535 (`GPU_NOT_FOUND`, `INVALID_STATE`, `RESET_TYPE_NOT_SUPPORTED`) are listed by name
//! only: Perfy maps any code it does not name like an unknown error (`Transient`).

use perfy_model::status::ReasonCode;

/// `NVML_SUCCESS`.
pub const SUCCESS: i32 = 0;
/// `NVML_ERROR_UNINITIALIZED`.
pub const UNINITIALIZED: i32 = 1;
/// `NVML_ERROR_INVALID_ARGUMENT`.
pub const INVALID_ARGUMENT: i32 = 2;
/// `NVML_ERROR_NOT_SUPPORTED`: the call is not available on the device (GeForce has "limited support").
pub const NOT_SUPPORTED: i32 = 3;
/// `NVML_ERROR_NO_PERMISSION`.
pub const NO_PERMISSION: i32 = 4;
/// `NVML_ERROR_NOT_FOUND`.
pub const NOT_FOUND: i32 = 6;
/// `NVML_ERROR_INSUFFICIENT_SIZE`.
pub const INSUFFICIENT_SIZE: i32 = 7;
/// `NVML_ERROR_DRIVER_NOT_LOADED`.
pub const DRIVER_NOT_LOADED: i32 = 9;
/// `NVML_ERROR_LIBRARY_NOT_FOUND`.
pub const LIBRARY_NOT_FOUND: i32 = 12;
/// `NVML_ERROR_FUNCTION_NOT_FOUND`.
pub const FUNCTION_NOT_FOUND: i32 = 13;
/// `NVML_ERROR_GPU_IS_LOST`.
pub const GPU_IS_LOST: i32 = 15;
/// `NVML_ERROR_LIB_RM_VERSION_MISMATCH`: the library and the kernel driver differ (a driver update before a
/// reboot).
pub const LIB_RM_VERSION_MISMATCH: i32 = 18;
/// `NVML_ERROR_ARGUMENT_VERSION_MISMATCH`.
pub const ARGUMENT_VERSION_MISMATCH: i32 = 25;
/// `NVML_ERROR_DEPRECATED`.
pub const DEPRECATED: i32 = 26;
/// `NVML_ERROR_UNKNOWN`.
pub const UNKNOWN: i32 = 999;

/// The documented name of each numbered code.
const NAMES: [(i32, &str); 29] = [
    (0, "SUCCESS"),
    (1, "UNINITIALIZED"),
    (2, "INVALID_ARGUMENT"),
    (3, "NOT_SUPPORTED"),
    (4, "NO_PERMISSION"),
    (5, "ALREADY_INITIALIZED"),
    (6, "NOT_FOUND"),
    (7, "INSUFFICIENT_SIZE"),
    (8, "INSUFFICIENT_POWER"),
    (9, "DRIVER_NOT_LOADED"),
    (10, "TIMEOUT"),
    (11, "IRQ_ISSUE"),
    (12, "LIBRARY_NOT_FOUND"),
    (13, "FUNCTION_NOT_FOUND"),
    (14, "CORRUPTED_INFOROM"),
    (15, "GPU_IS_LOST"),
    (16, "RESET_REQUIRED"),
    (17, "OPERATING_SYSTEM"),
    (18, "LIB_RM_VERSION_MISMATCH"),
    (19, "IN_USE"),
    (20, "MEMORY"),
    (21, "NO_DATA"),
    (22, "VGPU_ECC_NOT_SUPPORTED"),
    (23, "INSUFFICIENT_RESOURCES"),
    (24, "FREQ_NOT_SUPPORTED"),
    (25, "ARGUMENT_VERSION_MISMATCH"),
    (26, "DEPRECATED"),
    (27, "NOT_READY"),
    (999, "UNKNOWN"),
];

/// The documented name of `code` (`NVML_ERROR_` prefix left out), or `None` for a code Perfy does not number.
pub fn name(code: i32) -> Option<&'static str> {
    NAMES.iter().find(|(c, _)| *c == code).map(|(_, n)| *n)
}

/// `code` as text: its name, or `code N`.
pub fn text(code: i32) -> String {
    name(code).map_or_else(|| format!("code {code}"), str::to_owned)
}

/// The reason code of a failed NVML call (never called with [`SUCCESS`]):
///
/// - the device or driver cannot give the value: `NOT_SUPPORTED`, `FUNCTION_NOT_FOUND`, `DEPRECATED`, and the
///   argument errors that mean this driver does not take Perfy's call (`INVALID_ARGUMENT`, `INSUFFICIENT_SIZE`,
///   `ARGUMENT_VERSION_MISMATCH`): `NotSupported`;
/// - no NVIDIA driver or GPU: `DRIVER_NOT_LOADED`, `LIBRARY_NOT_FOUND`, `NOT_FOUND`: `NotPresent`;
/// - `NO_PERMISSION`: `NeedsElevation` (the agent never elevates; the value stays unread);
/// - anything else (lost GPU, timeouts, a driver updated before a reboot, unknown codes): `Transient`.
pub fn reason(code: i32) -> ReasonCode {
    match code {
        NOT_SUPPORTED
        | FUNCTION_NOT_FOUND
        | DEPRECATED
        | INVALID_ARGUMENT
        | INSUFFICIENT_SIZE
        | ARGUMENT_VERSION_MISMATCH => ReasonCode::NotSupported,
        DRIVER_NOT_LOADED | LIBRARY_NOT_FOUND | NOT_FOUND => ReasonCode::NotPresent,
        NO_PERMISSION => ReasonCode::NeedsElevation,
        _ => ReasonCode::Transient,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_success_is_zero() {
        for (i, (code, n)) in NAMES.iter().enumerate() {
            assert!(!n.is_empty());
            assert!(
                NAMES.iter().skip(i + 1).all(|(c, m)| c != code && m != n),
                "{code}"
            );
        }
        assert_eq!(name(SUCCESS), Some("SUCCESS"));
        assert_eq!(name(NOT_SUPPORTED), Some("NOT_SUPPORTED"));
        assert_eq!(name(UNKNOWN), Some("UNKNOWN"));
        assert_eq!(text(28), "code 28");
    }

    /// Every numbered error code maps to one of the five reasons Perfy uses for NVML, and the common ones to the
    /// documented meaning.
    #[test]
    fn every_error_maps_to_a_reason() {
        let used = [
            ReasonCode::NotSupported,
            ReasonCode::NotPresent,
            ReasonCode::NeedsElevation,
            ReasonCode::Transient,
        ];
        for (code, _) in NAMES.iter().filter(|(c, _)| *c != SUCCESS) {
            assert!(used.contains(&reason(*code)), "{code}");
        }
        assert_eq!(reason(NOT_SUPPORTED), ReasonCode::NotSupported);
        assert_eq!(reason(FUNCTION_NOT_FOUND), ReasonCode::NotSupported);
        assert_eq!(reason(DRIVER_NOT_LOADED), ReasonCode::NotPresent);
        assert_eq!(reason(NO_PERMISSION), ReasonCode::NeedsElevation);
        assert_eq!(reason(GPU_IS_LOST), ReasonCode::Transient);
        assert_eq!(reason(LIB_RM_VERSION_MISMATCH), ReasonCode::Transient);
        assert_eq!(reason(UNINITIALIZED), ReasonCode::Transient);
        assert_eq!(reason(-1), ReasonCode::Transient, "an undocumented code");
    }
}
