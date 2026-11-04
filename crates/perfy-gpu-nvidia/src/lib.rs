//! NVIDIA GPU sensors for the per-user agent (CP.1, docs/design/compatibility.md §3.1, DEC-122, DEC-123): NVML
//! (`nvml.dll`, shipped with the NVIDIA driver) loaded through `perfy-win`'s verified loader, with hand-written
//! declarations of the read-only calls Perfy makes.
//!
//! Allowed dependencies: `perfy-model`, `perfy-win`; no third-party crate. Linked into `perfy-agent.exe` only
//! (`cargo xtask graph`). `unsafe` is allowed here, as in `perfy-win`, `perfy-gpu-amd` and `perfy-broker` (DEC-123);
//! every unsafe block carries a `// SAFETY:` justification, and the vendor FFI lives in [`ffi`] only.
//!
//! - [`ffi`]: the declarations (written from NVIDIA's public NVML API Reference, C-D1), symbol resolution with the
//!   documented fallbacks, and safe wrappers of each call;
//! - [`codes`]: NVML return codes and their reason codes; [`units`]: the values read and their SI conversion;
//! - [`pins`]: where `nvml.dll` is loaded from and its trust entry (signer and version range, C-D4);
//! - [`monitor`]: the agent's session (open, GPUs and PnP matching, reads);
//! - [`report`]: the read-only probe report (`perfy-agent --probe-nvml <file>`), redacted.
//!
//! Tests run against a first-party fake (`examples/fake_nvml`, built as `perfy_fake_nvml.dll`), loaded through
//! `perfy_win::vendor::load_test_dll` in test builds only; no NVIDIA hardware or file is needed.

// The panic lints (unwrap_used, expect_used, panic) are denied in [workspace.lints] (DEC-136, LINT-2).
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod codes;
pub mod ffi;
pub mod monitor;
pub mod pins;
pub mod report;
pub mod units;

#[cfg(test)]
pub(crate) mod fake;
