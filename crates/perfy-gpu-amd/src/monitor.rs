//! The agent's ADLX session for continuous reads (sensors.md §5.4, M4a.3): open once, read the GPUs and their
//! support maps, then one current sample per GPU per read.
//!
//! - Opening follows the M0b.6 dump: the System32 `amdadlx64.dll` verified by its catalog signer and version window
//!   (SG3a D1, [`pins::WINDOW_ADLX`]; a build of the window whose hash is not an audited marker is
//!   [`Build::Unaudited`]) with the driver-store link rule (DEC-93), the VC runtime preloaded from System32, the
//!   verified file loaded by full path, the module audit after loading and after `ADLXInitialize`. Any refusal closes the session and names its `ReasonCode`
//!   (`HashNotAllowListed`, `VersionNotAllowListed`, `SignatureInvalid`, `UnsafeDirectoryAcl`,
//!   `VendorRuntimeMissing`; `NotPresent` when the runtime is not installed).
//! - Reads use `GetCurrentGPUMetrics` (current-sample mode): nothing is tracked or set in the driver (no
//!   `StartPerformanceMetricsTracking`), and the agent reads once per configured interval.
//! - The GPU and performance interfaces are acquired for each read and released after it, so no interface outlives
//!   the session; dropping the [`Monitor`] calls `ADLXTerminate`, then frees the DLL. After a resume the agent
//!   drops and reopens it (sensors.md §5.4).

use crate::adlx::{MetricSupport, MetricValue, PowerLimit, Session};
use crate::dump::{Options, pnp_hardware_id};
use crate::pins;
use perfy_model::status::ReasonCode;
use perfy_win::vendor::{self, Build, Links, Refusal, RefusalClass, VC_RUNTIME};

/// Why ADLX does not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unavailable {
    pub reason: ReasonCode,
    pub detail: String,
}

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.reason, self.detail)
    }
}

/// The reason code of a loader refusal.
pub fn reason_of(r: &Refusal) -> ReasonCode {
    match r.class() {
        RefusalClass::UnsafeDirectoryAcl => ReasonCode::UnsafeDirectoryAcl,
        RefusalClass::HashNotAllowListed => ReasonCode::HashNotAllowListed,
        RefusalClass::VersionNotAllowListed => ReasonCode::VersionNotAllowListed,
        RefusalClass::SignatureInvalid => ReasonCode::SignatureInvalid,
        RefusalClass::RuntimeMissing => ReasonCode::VendorRuntimeMissing,
        RefusalClass::Os => match r {
            Refusal::Os(e) if e.code().is_some_and(|(_, c)| c == 2 || c == 3) => {
                ReasonCode::NotPresent
            }
            _ => ReasonCode::Transient,
        },
    }
}

fn refused(stage: &str, r: &Refusal, profile: Option<&str>) -> Unavailable {
    Unavailable {
        reason: reason_of(r),
        detail: crate::dump::redact_profile(&format!("{stage}: {r}"), profile),
    }
}

/// The process-wide module audit while the ADLX and ADL sessions are open (SG3A-F06, threat-model §9.4 step 7):
/// the agent runs it periodically, since vendor code and the shell property read can load modules after the
/// audits at open. A foreign module is reported like a refusal at open.
pub fn audit(opts: &Options) -> Result<(), Unavailable> {
    let profile = std::env::var("USERPROFILE").ok();
    let adlx = format!("{}\\{}", opts.system32, pins::ADLX_DLL);
    let adl = format!("{}\\{}", opts.system32, pins::ADL_DLL);
    vendor::audit_modules(&opts.install_dir, &[adlx.as_str(), adl.as_str()])
        .map(|_| ())
        .map_err(|r| refused("periodic module audit", &r, profile.as_deref()))
}

/// One GPU of the session: its PnP instance id (upper case, as the entity key wants it) and support map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuFacts {
    pub pnp: String,
    pub support: Vec<MetricSupport>,
}

impl GpuFacts {
    /// Whether ADLX says `metric` (an [`crate::adlx::METRICS`] name) is supported. A supported metric may have
    /// no range (M0b.6), so only the supported flag counts.
    pub fn supports(&self, metric: &str) -> bool {
        self.support
            .iter()
            .any(|m| m.metric == metric && matches!(m.supported, Some(Ok(true))))
    }
}

/// One GPU of a read: its PnP instance id at the read (upper case; `None` when ADLX did not give it), the ADLX
/// timestamp of the sample in milliseconds (`IADLXGPUMetrics::TimeStamp`; `None` when the read failed) and its
/// current values in ADLX units, or the ADLX code of a failed read of that GPU. Item 309 (ING-07): the caller
/// compares the timestamp with the previous read's, so a sample that did not advance is not taken as a new reading.
#[derive(Debug, Clone, PartialEq)]
pub struct GpuRead {
    pub pnp: Option<String>,
    pub stamp: Option<i64>,
    pub values: Result<Vec<MetricValue>, i32>,
}

/// One read: per GPU, in the order of ADLX's GPU list at the read (SG3A-F14: the caller checks it against the order
/// of [`Monitor::gpus`] at open with the PnP ids).
pub type Sample = Vec<GpuRead>;

/// The manual power limit of one GPU at a read (`Monitor::power_limits`), or the ADLX code of its failure.
#[derive(Debug, Clone, PartialEq)]
pub struct GpuPowerLimit {
    pub pnp: Option<String>,
    pub limit: Result<Option<PowerLimit>, i32>,
}

/// The board power cap in watts (#79): ADLX reports the limit as a percentage of the card's default, and
/// the board-power sensor's range maximum is the watt value of the range's maximum percentage (for
/// example, a range of -30..=+10 % with a sensor to 242 W gives a 220 W default, the board power the card
/// holds at 0 %). `None` for any input that cannot mean that: a percentage at or below -100, a current value
/// outside the reported range, a non-positive or implausible sensor maximum, or a result outside
/// 1..=2000 W. Nothing is clamped into looking plausible; an unknown cap simply gives no `power` tag.
pub fn power_cap_w(limit: &PowerLimit, sensor_max_w: f64) -> Option<f64> {
    if !sensor_max_w.is_finite() || !(1.0..=2000.0).contains(&sensor_max_w) {
        return None;
    }
    if limit.range.min > limit.range.max
        || limit.range.max <= -100
        || !(limit.range.min..=limit.range.max).contains(&limit.current_pct)
    {
        return None;
    }
    let default_w = sensor_max_w / (1.0 + f64::from(limit.range.max) / 100.0);
    let cap = default_w * (1.0 + f64::from(limit.current_pct) / 100.0);
    (cap.is_finite() && (1.0..=2000.0).contains(&cap)).then_some(cap)
}

/// The hotspot limit in °C from the hotspot sensor's range maximum (#79, GP-04: 110 °C measured on the
/// RX 9070), or `None` outside 50..=150 °C.
pub fn hotspot_limit_c(sensor_max_c: f64) -> Option<f64> {
    (sensor_max_c.is_finite() && (50.0..=150.0).contains(&sensor_max_c)).then_some(sensor_max_c)
}

/// An open ADLX session.
pub struct Monitor {
    session: Session,
    build: Build,
}

impl Monitor {
    /// Verifies, loads and initialises ADLX from `opts.system32`; the module audit accepts System32, WinSxS,
    /// `opts.install_dir` and the verified file.
    pub fn open(opts: &Options) -> Result<Monitor, Unavailable> {
        let profile = std::env::var("USERPROFILE").ok();
        let profile = profile.as_deref();
        let path = format!("{}\\{}", opts.system32, pins::ADLX_DLL);
        let (held, build) = vendor::verify_window(
            &path,
            &pins::WINDOW_ADLX,
            Links::DriverStore,
            vendor::unix_now(),
        )
        .map_err(|r| refused("verify", &r, profile))?;
        vendor::preload_vc_runtime(&VC_RUNTIME).map_err(|r| refused("vc-runtime", &r, profile))?;
        let module = held.load().map_err(|r| refused("load", &r, profile))?;
        let verified = [path.as_str()];
        vendor::audit_modules(&opts.install_dir, &verified)
            .map_err(|r| refused("module audit after load", &r, profile))?;
        let session = Session::start(module).map_err(|e| Unavailable {
            reason: ReasonCode::NotSupported,
            detail: e.to_string(),
        })?;
        vendor::audit_modules(&opts.install_dir, &verified)
            .map_err(|r| refused("module audit after ADLXInitialize", &r, profile))?;
        Ok(Monitor { session, build })
    }

    /// Whether the loaded runtime is an audited build ([`pins::WINDOW_ADLX`] markers).
    pub fn build(&self) -> Build {
        self.build
    }

    /// `ADLXQueryFullVersion` as `a.b.c.d`.
    pub fn version(&self) -> Option<String> {
        self.session.full_version().map(|v| {
            format!(
                "{}.{}.{}.{}",
                v >> 48,
                (v >> 32) & 0xFFFF,
                (v >> 16) & 0xFFFF,
                v & 0xFFFF
            )
        })
    }

    /// The GPUs and their support maps.
    pub fn gpus(&self) -> Result<Vec<GpuFacts>, i32> {
        let perf = self.session.performance()?;
        let mut out = Vec::new();
        for gpu in self.session.gpus()? {
            let pnp = gpu.info().pnp?.to_ascii_uppercase();
            let (support, _) = perf.support(&gpu)?;
            out.push(GpuFacts { pnp, support });
        }
        Ok(out)
    }

    /// The manual power limit of every GPU (#79), in the order of the GPU list now, with each GPU's PnP
    /// id: `Ok(None)` per GPU when manual power tuning is unsupported there. Read-only (getters only).
    pub fn power_limits(&self) -> Result<Vec<GpuPowerLimit>, i32> {
        let tuning = self.session.tuning()?;
        let mut out = Vec::new();
        for gpu in self.session.gpus()? {
            out.push(GpuPowerLimit {
                pnp: gpu.pnp().ok().map(|p| p.to_ascii_uppercase()),
                limit: tuning.power_limit(&gpu),
            });
        }
        Ok(out)
    }

    /// One current sample of every GPU, in the order of the GPU list now, with each GPU's PnP id. `Err` when the
    /// GPU list itself fails (the session is then reopened).
    pub fn sample(&self) -> Result<Sample, i32> {
        let perf = self.session.performance()?;
        Ok(self
            .session
            .gpus()?
            .iter()
            .map(|gpu| {
                let current = perf.current(gpu);
                GpuRead {
                    pnp: gpu.pnp().ok().map(|p| p.to_ascii_uppercase()),
                    stamp: current.as_ref().ok().map(|(stamp, _, _)| *stamp),
                    values: current.map(|(_, values, _)| values),
                }
            })
            .collect())
    }
}

/// The ADL PMLog sensor read for memory activity (`ADL_PMLOG_INFO_ACTIVITY_MEM`).
pub const PMLOG_ACTIVITY_MEM: usize = 20;

/// One GPU of the ADL session: the PnP instance id of its first adapter entry (the device's own id, upper case),
/// that entry's index and the PMLog sensors the driver marks supported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdlGpu {
    pub pnp: String,
    pub index: i32,
    pub supported: Vec<usize>,
}

/// An open ADL session (M4a.7): opened like ADLX (verified `atiadlxx.dll`, driver-store link rule, VC runtime,
/// module audits), read-only PMLog queries.
pub struct AdlMonitor {
    session: crate::adl::Session,
    build: Build,
}

impl AdlMonitor {
    pub fn open(opts: &Options) -> Result<AdlMonitor, Unavailable> {
        let profile = std::env::var("USERPROFILE").ok();
        let profile = profile.as_deref();
        let path = format!("{}\\{}", opts.system32, pins::ADL_DLL);
        let (held, build) = vendor::verify_window(
            &path,
            &pins::WINDOW_ADL,
            Links::DriverStore,
            vendor::unix_now(),
        )
        .map_err(|r| refused("verify", &r, profile))?;
        vendor::preload_vc_runtime(&VC_RUNTIME).map_err(|r| refused("vc-runtime", &r, profile))?;
        let module = held.load().map_err(|r| refused("load", &r, profile))?;
        let verified = [path.as_str()];
        vendor::audit_modules(&opts.install_dir, &verified)
            .map_err(|r| refused("module audit after load", &r, profile))?;
        let session = crate::adl::Session::start(module).map_err(|e| Unavailable {
            reason: ReasonCode::NotSupported,
            detail: e.to_string(),
        })?;
        vendor::audit_modules(&opts.install_dir, &verified)
            .map_err(|r| refused("module audit after ADL2_Main_Control_Create", &r, profile))?;
        Ok(AdlMonitor { session, build })
    }

    /// Whether the loaded runtime is an audited build ([`pins::WINDOW_ADL`] markers).
    pub fn build(&self) -> Build {
        self.build
    }

    /// The GPUs (one per PCI location) and their supported PMLog sensors.
    pub fn gpus(&self) -> Result<Vec<AdlGpu>, i32> {
        let mut out: Vec<(crate::adl::Adapter, AdlGpu)> = Vec::new();
        for a in self.session.adapters()? {
            let at = (a.bus, a.device, a.function);
            if out.iter().any(|(f, _)| (f.bus, f.device, f.function) == at) {
                continue;
            }
            let supported = self
                .session
                .pmlog(a.index)
                .map(|s| s.iter().map(|x| x.code).collect())
                .unwrap_or_default();
            let gpu = AdlGpu {
                pnp: a.pnp.clone(),
                index: a.index,
                supported,
            };
            out.push((a, gpu));
        }
        Ok(out.into_iter().map(|(_, g)| g).collect())
    }

    /// The current value of PMLog sensor `code` of adapter `index`, if supported.
    pub fn read(&self, index: i32, code: usize) -> Result<Option<i32>, i32> {
        Ok(self
            .session
            .pmlog(index)?
            .into_iter()
            .find(|s| s.code == code)
            .map(|s| s.value))
    }
}

/// The hardware id of a PnP instance id (for logs: the instance part is left out).
pub fn hardware_id(pnp: &str) -> String {
    pnp_hardware_id(pnp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_testkit::TestDir;

    /// This machine's profile (`tests/machines/profile.rs`, read at run time): the discrete GPU's board power.
    #[path = "../../../../../tests/machines/profile.rs"]
    mod machine_profile;

    /// #79: the watt conversion, from the values of a 220 W card (−30..=+10 %, sensor to 242 W)
    /// and for inputs that cannot mean a cap (fault battery: absent, garbage, out of range).
    #[test]
    fn the_power_cap_conversion_takes_only_plausible_inputs() {
        use crate::adlx::IntRange;
        let at = |current_pct: i32| PowerLimit {
            range: IntRange {
                min: -30,
                max: 10,
                step: 1,
            },
            current_pct,
        };
        let cap = power_cap_w(&at(0), 242.0).expect("cap");
        assert!((cap - 220.0).abs() < 0.1, "{cap}");
        assert!((power_cap_w(&at(10), 242.0).expect("cap") - 242.0).abs() < 0.1);
        assert!((power_cap_w(&at(-30), 242.0).expect("cap") - 154.0).abs() < 0.1);
        for bad in [
            at(11),
            at(-31),
            PowerLimit {
                range: IntRange {
                    min: 10,
                    max: -30,
                    step: 1,
                },
                current_pct: 0,
            },
            PowerLimit {
                range: IntRange {
                    min: -200,
                    max: -100,
                    step: 1,
                },
                current_pct: -100,
            },
            // A range entirely below -100 % (N4-GPUCAP-03): both factors are negative, so without the
            // `range.max <= -100` guard the cap would read 242 W, 484 W and 242 W.
            PowerLimit {
                range: IntRange {
                    min: -200,
                    max: -150,
                    step: 1,
                },
                current_pct: -150,
            },
            PowerLimit {
                range: IntRange {
                    min: -200,
                    max: -150,
                    step: 1,
                },
                current_pct: -200,
            },
            PowerLimit {
                range: IntRange {
                    min: -300,
                    max: -101,
                    step: 1,
                },
                current_pct: -101,
            },
        ] {
            assert_eq!(power_cap_w(&bad, 242.0), None, "{bad:?}");
        }
        for sensor in [0.0, -1.0, f64::NAN, f64::INFINITY, 2001.0] {
            assert_eq!(power_cap_w(&at(0), sensor), None, "{sensor}");
        }
        assert_eq!(hotspot_limit_c(110.0), Some(110.0));
        for bad in [0.0, 49.9, 150.1, f64::NAN] {
            assert_eq!(hotspot_limit_c(bad), None, "{bad}");
        }
    }

    /// A folder without the runtime standing in for System32: `NotPresent`, nothing loaded.
    #[test]
    fn os_a_missing_runtime_is_not_present() {
        let dir = TestDir::new("adlx-monitor-missing");
        let folder = std::fs::canonicalize(dir.path()).unwrap();
        let folder = folder.to_str().unwrap();
        let opts = Options {
            system32: folder.strip_prefix("\\\\?\\").unwrap_or(folder).to_owned(),
            install_dir: String::new(),
            settle_ms: 0,
        };
        let e = Monitor::open(&opts).err().unwrap();
        assert_eq!(e.reason, ReasonCode::NotPresent, "{e}");
        assert!(!perfy_win::dll::is_loaded(pins::ADLX_DLL));
    }

    /// SG3A-F06: the periodic audit passes for this process with its own folder as install folder and reports a
    /// module outside the allowed folders (here the test executable itself, with another install folder).
    #[test]
    fn os_the_periodic_audit_reports_a_foreign_module() {
        let exe = std::env::current_exe().unwrap();
        let install = exe.parent().unwrap().to_str().unwrap().to_owned();
        let install = install
            .strip_prefix("\\\\?\\")
            .unwrap_or(&install)
            .to_owned();
        let system32 = vendor::system32().unwrap();
        let ok = Options {
            system32: system32.clone(),
            install_dir: install,
            settle_ms: 0,
        };
        assert_eq!(audit(&ok), Ok(()));
        let foreign = Options {
            install_dir: format!("{system32}\\drivers"),
            ..ok
        };
        let e = audit(&foreign).unwrap_err();
        assert_eq!(e.reason, ReasonCode::UnsafeDirectoryAcl, "{e}");
        assert!(
            e.detail
                .starts_with("periodic module audit: foreign module"),
            "{e}"
        );
    }

    #[test]
    fn refusal_classes_map_to_reason_codes() {
        let os = |code| Refusal::Os(perfy_win::Error::win32("CreateFileW", code));
        assert_eq!(reason_of(&os(2)), ReasonCode::NotPresent);
        assert_eq!(reason_of(&os(3)), ReasonCode::NotPresent);
        assert_eq!(reason_of(&os(5)), ReasonCode::Transient);
        assert_eq!(
            reason_of(&Refusal::ReparsePoint {
                path: "x".to_owned()
            }),
            ReasonCode::UnsafeDirectoryAcl
        );
    }

    /// This machine (hw tier): ADLX opens as the user and every listed GPU answers a sample; the RX 9070 supports
    /// the metrics of capabilities.md §6. The integrated GPU (DEV_13C0) is listed exactly when the machine profile
    /// says it is switched on (`integrated_gpu_on`, as the agent's and the inventory's hw tests).
    #[test]
    fn hw_adlx_opens_and_samples_every_gpu() {
        let opts = Options::for_this_process().unwrap();
        let m = Monitor::open(&opts).unwrap();
        let gpus = m.gpus().unwrap();
        let ids: Vec<String> = gpus.iter().map(|g| hardware_id(&g.pnp)).collect();
        let igpu_on = machine_profile::this_machine().integrated_gpu_on();
        let expected: &[&str] = if igpu_on {
            &["DEV_7550", "DEV_13C0"]
        } else {
            &["DEV_7550"]
        };
        assert_eq!(
            gpus.len(),
            expected.len(),
            "{ids:?}; the integrated GPU is listed exactly when `enabled` in {} says it is on",
            machine_profile::path().display()
        );
        for id in expected {
            assert!(gpus.iter().any(|g| g.pnp.contains(id)), "{id}: {ids:?}");
        }
        let dgpu = gpus
            .iter()
            .find(|g| g.pnp.contains("DEV_7550"))
            .expect("the RX 9070");
        for metric in [
            "GPUUsage",
            "GPUClockSpeed",
            "GPUVRAMClockSpeed",
            "GPUTemperature",
            "GPUHotspotTemperature",
            "GPUMemoryTemperature",
            "GPUTotalBoardPower",
            "GPUFanSpeed",
            "GPUFanDuty",
            "GPUVRAM",
            "GPUVoltage",
        ] {
            assert!(dgpu.supports(metric), "{metric}");
        }
        for metric in ["GPUPower", "GPUIntakeTemperature", "NPUFrequency"] {
            assert!(!dgpu.supports(metric), "{metric}");
        }
        let sample = m.sample().unwrap();
        assert_eq!(sample.len(), gpus.len());
        assert!(sample.iter().all(|r| r.values.is_ok()));
        let order: Vec<Option<String>> = gpus.iter().map(|g| Some(g.pnp.clone())).collect();
        let now: Vec<Option<String>> = sample.iter().map(|r| r.pnp.clone()).collect();
        assert_eq!(
            now, order,
            "the PnP ids of a read are those of the list at open"
        );
    }

    /// This machine (hw tier): ADL opens as the user; the RX 9070 has the memory activity sensor and the
    /// throttler status is not supported on it (M4a.7 dump).
    #[test]
    fn hw_adl_opens_and_reads_the_memory_activity() {
        let m = AdlMonitor::open(&Options::for_this_process().unwrap()).unwrap();
        let gpus = m.gpus().unwrap();
        let dgpu = gpus
            .iter()
            .find(|g| g.pnp.contains("DEV_7550"))
            .expect("the RX 9070");
        assert!(dgpu.supported.contains(&PMLOG_ACTIVITY_MEM), "{dgpu:?}");
        assert!(!dgpu.supported.contains(&35), "THROTTLER_STATUS");
        let v = m.read(dgpu.index, PMLOG_ACTIVITY_MEM).unwrap().unwrap();
        assert!((0..=100).contains(&v), "{v}");
    }

    /// N4-GPUCAP-05, this machine (hw tier): the ADLX tuning getters of #79 answer as the conversion expects. The
    /// RX 9070 supports manual power tuning and its slider range holds 0 % and the current value; converted with
    /// its board-power sensor maximum, the 0 % cap is the card's default board power (the machine profile's
    /// `board_power_w_default`, within 3.5 %; GP-02, GP-06) and the cap at the current setting lies between the
    /// stock -30 % and +10 % values (1 W slack), whatever the slider is set to. Another GPU (the iGPU, when it is
    /// enabled) answers unsupported or an error, without a panic; the PnP ids are those of the GPU list, in order. A
    /// driver that changes the sensor range (a sensor to the default itself would give a default 9 % low) or the
    /// tuning answer fails here first.
    #[test]
    fn hw_the_discrete_gpu_power_limit_converts_within_its_slider_range() {
        let expected = machine_profile::this_machine().discrete_gpu_number("board_power_w_default");
        let m = Monitor::open(&Options::for_this_process().unwrap()).unwrap();
        let gpus = m.gpus().unwrap();
        let limits = m.power_limits().unwrap();
        let order: Vec<Option<String>> = gpus.iter().map(|g| Some(g.pnp.clone())).collect();
        let read: Vec<Option<String>> = limits.iter().map(|l| l.pnp.clone()).collect();
        assert_eq!(
            read, order,
            "the PnP ids of the read are those of the list at open"
        );
        assert!(
            gpus.iter().any(|g| g.pnp.contains("DEV_7550")),
            "the RX 9070"
        );
        for (g, l) in gpus.iter().zip(&limits) {
            eprintln!("{}: {:?}", hardware_id(&g.pnp), l.limit);
            if !g.pnp.contains("DEV_7550") {
                assert!(matches!(l.limit, Ok(None) | Err(_)), "{:?}", l.limit);
                continue;
            }
            let limit = l
                .limit
                .as_ref()
                .expect("the tuning read")
                .expect("manual power tuning supported");
            let slider = limit.range.min..=limit.range.max;
            assert!(
                slider.contains(&0) && slider.contains(&limit.current_pct),
                "{limit:?}"
            );
            let sensor_max = g
                .support
                .iter()
                .find(|s| s.metric == "GPUTotalBoardPower")
                .and_then(|s| s.range.as_ref())
                .and_then(|r| r.as_ref().ok())
                .map(|(_, hi)| f64::from(*hi))
                .expect("the board-power sensor range");
            let default = PowerLimit {
                current_pct: 0,
                ..limit
            };
            let default_w = power_cap_w(&default, sensor_max).expect("a plausible default");
            let cap = power_cap_w(&limit, sensor_max).expect("a plausible cap");
            eprintln!(
                "cap {cap:.1} W (default {default_w:.1} W) from {limit:?} and a {sensor_max} W sensor maximum"
            );
            assert!(
                (expected * 0.965..=expected * 1.035).contains(&default_w),
                "{default_w} W at 0 % from {limit:?} and {sensor_max} W, {expected} W expected"
            );
            assert!(
                (expected * 0.7 - 1.0..=expected * 1.1 + 1.0).contains(&cap),
                "{cap} W from {limit:?} and {sensor_max} W"
            );
        }
    }
}
