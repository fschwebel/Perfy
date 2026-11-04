//! `power` source (LAP-03; docs/design/sensors.md section 18): Windows' effective power mode and Energy saver on
//! the system entity, every second on a slow lane of its own (group 1, the pattern of the EMI provider).
//!
//! - `power.effective_mode`: the latest `EFFECTIVE_POWER_MODE` of one registration kept for the provider's life
//!   ([`perfy_win::power::ModeWatch`], LAP-T10): started in the first `sample()`, on the lane and under its
//!   watchdog, so a slow registration at boot delays only this source; after a failure it is tried again every
//!   [`RETRY_TICKS`] ticks. The one-shot `effective_power_mode` is never called per tick (it leaks a slot per
//!   call). A mode is written as read (codes, DEC-125); before Windows' first callback the sample is invalid
//!   without a flag; while the registration is failing it is a source error.
//! - `power.saver`: `GetSystemPowerStatus` `SystemStatusFlag` as read (1 while Energy saver is on; another value
//!   is flagged by the catalogue's 0-1 range).
//!
//! One failure, one source (AGENTS.md section 15): the mode and the saver are read independently; when both fail
//! in the same tick, the tick is `Transient` (Degraded) and its detail names both errors. The factory never fails,
//! so the source exists on every PC. A registration that keeps failing while Energy saver reads gives source-error
//! samples of the mode and leaves the source status Ok, as `GpuTemperature` does for a GPU it cannot read: its
//! reason reaches the status only in a tick whose saver read fails too (N4-W2C-03). Whether session 0 accepts the
//! persistent registration is not measured: the M0b probe ran the one-shot form as the virtual account
//! (docs/hardware/capabilities.md sections 2 and 3). The values are read-only state of the power manager; nothing
//! is written anywhere.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use crate::provider::{Cadence, FrameWriter, Lane, Provider, ProviderError, TickCtx};
use perfy_model::frame::SampleFlags;
use perfy_model::identity::{EntityKey, SeriesDesc};
use perfy_model::status::ReasonCode;
use perfy_win::power::{self, ModeWatch};

/// Source name of the two series.
pub const SOURCE: &str = "power";
/// The sampling period: 1 s, on a slow lane of its own.
pub const PERIOD_US: i64 = 1_000_000;
/// Ticks between two registration attempts after a failure (1 min at 1 s).
pub const RETRY_TICKS: u32 = 60;
/// The two series, in their local index order.
pub const SERIES: [&str; 2] = ["power.effective_mode", "power.saver"];
const MODE: usize = 0;
const SAVER: usize = 1;

/// The OS calls of [`PowerMode`]: Windows ([`WindowsMode`]), or a script in tests.
pub trait ModeOs: Send {
    /// Starts the effective-power-mode registration ([`ModeWatch::start`]); called until it succeeds.
    fn start(&mut self) -> Result<(), perfy_win::Error>;
    /// The latest mode Windows sent since the registration started; `None` before its first callback.
    fn latest(&self) -> Option<i32>;
    /// `GetSystemPowerStatus` `SystemStatusFlag`.
    fn saver(&mut self) -> Result<u8, perfy_win::Error>;
}

/// This PC's power manager.
#[derive(Debug, Default)]
pub struct WindowsMode {
    watch: Option<ModeWatch>,
}

impl ModeOs for WindowsMode {
    fn start(&mut self) -> Result<(), perfy_win::Error> {
        if self.watch.is_none() {
            self.watch = Some(ModeWatch::start()?);
        }
        Ok(())
    }

    fn latest(&self) -> Option<i32> {
        self.watch.as_ref().and_then(ModeWatch::latest)
    }

    fn saver(&mut self) -> Result<u8, perfy_win::Error> {
        power::system_status().map(|s| s.saver)
    }
}

/// Where the registration stands.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Watch {
    /// Not tried yet, or due again.
    Due,
    Started,
    /// The last attempt failed with `error`; the next one is in `wait` ticks.
    Failed {
        error: String,
        wait: u32,
    },
}

/// The `power` provider.
pub struct PowerMode {
    os: Box<dyn ModeOs>,
    descs: Vec<SeriesDesc>,
    watch: Watch,
}

impl PowerMode {
    /// The provider on `os`. The descriptions come from the metric catalogue; an error there is a programming
    /// error, reported as `Unavailable{NotSupported}`.
    pub fn with_os(os: Box<dyn ModeOs>) -> Result<PowerMode, ProviderError> {
        let descs = SERIES
            .iter()
            .map(|m| {
                perfy_model::metrics::desc(m, EntityKey::system(), SOURCE).map_err(|e| {
                    ProviderError::Unavailable {
                        reason: ReasonCode::NotSupported,
                        detail: format!("invalid series description: {e}"),
                    }
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(PowerMode {
            os,
            descs,
            watch: Watch::Due,
        })
    }

    /// The effective mode of this tick: `Ok(None)` before the first callback, `Err` while the registration fails.
    fn mode(&mut self) -> Result<Option<i32>, String> {
        match &mut self.watch {
            Watch::Started => return Ok(self.os.latest()),
            Watch::Failed { error, wait } if *wait > 0 => {
                *wait = wait.saturating_sub(1);
                return Err(error.clone());
            }
            Watch::Due | Watch::Failed { .. } => {}
        }
        match self.os.start() {
            Ok(()) => {
                self.watch = Watch::Started;
                Ok(self.os.latest())
            }
            Err(e) => {
                let error = format!("effective power mode: {e}");
                self.watch = Watch::Failed {
                    error: error.clone(),
                    wait: RETRY_TICKS.saturating_sub(1),
                };
                Err(error)
            }
        }
    }
}

impl Provider for PowerMode {
    fn source(&self) -> &str {
        SOURCE
    }

    fn describe(&self) -> Vec<SeriesDesc> {
        self.descs.clone()
    }

    fn cadence(&self) -> Cadence {
        Cadence {
            period_us: PERIOD_US,
            lane: Lane::Slow,
        }
    }

    fn sample(&mut self, _ctx: &TickCtx, out: &mut FrameWriter) -> Result<(), ProviderError> {
        let mode = self.mode();
        let saver = self.os.saver().map_err(|e| format!("Energy saver: {e}"));
        if let (Err(m), Err(s)) = (&mode, &saver) {
            return Err(ProviderError::Transient(format!("{m}; {s}")));
        }
        match mode {
            Ok(Some(m)) => out.put(MODE, f64::from(m)),
            Ok(None) => out.invalid(MODE, SampleFlags::NONE),
            Err(_) => out.invalid(MODE, SampleFlags::SOURCE_ERROR),
        }
        match saver {
            Ok(v) => out.put(SAVER, f64::from(v)),
            Err(_) => out.invalid(SAVER, SampleFlags::SOURCE_ERROR),
        }
        Ok(())
    }
}

/// Builds the `power` provider on this PC's power manager; it never fails on a working Windows.
pub fn factory() -> Result<Box<dyn Provider>, ProviderError> {
    Ok(Box::new(PowerMode::with_os(Box::new(
        WindowsMode::default(),
    ))?))
}

#[cfg(test)]
#[path = "power_mode_tests.rs"]
mod tests;
