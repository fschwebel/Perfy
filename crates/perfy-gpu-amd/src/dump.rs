//! The M0b.6 ADLX and ADL capability dump (`docs/design/sensors.md` §13 item 4), run once as the user,
//! never elevated. Per GPU: the ADLX support map with ranges, the sampling-interval and history ranges,
//! one current sample, ADLX VRAM next to the D3DKMT byte counts (MB or MiB); for both runtimes the
//! verification result (path, link rule, ancestors, SHA-256, version, catalog signer).
//!
//! The ADLX runtime is loaded only after `perfy_win::vendor` verified it (the driver-store link rule,
//! the catalog signer and version window of SG3a D1) and the VC runtime was preloaded from System32; the
//! process-wide module audit runs after loading, after `ADLXInitialize` and after the last call. When the
//! runtime is missing or refused, the dump records why and ends normally. ADL is verified but not loaded:
//! its PMLog FFI is written from AMD's MIT ADL headers (SG3a-06), not part of this crate yet.
//!
//! Output holds no serial number: ADLX `UniqueId` and the BIOS part number are not read, PnP strings are
//! cut to the enumerator and hardware id, and paths under the user profile are written as
//! `%USERPROFILE%`.

use crate::adlx::{self, MetricSupport, MetricValue, Session};
use crate::json::{Json, obj};
use crate::pins;
use crate::vram;
use perfy_win::d3dkmt;
use perfy_win::vendor::{self, Build, Links, Refusal, SignerWindow, VC_RUNTIME};

/// Where the dump looks for the runtimes and which folder the module audit accepts besides System32.
#[derive(Clone, Debug)]
pub struct Options {
    /// The System32 folder (tests pass another folder to simulate a machine without the runtime).
    pub system32: String,
    /// The folder of the running executable (its own module lies there).
    pub install_dir: String,
    /// Pause between `ADLXInitialize` and the sample, in ms.
    pub settle_ms: u64,
}

impl Options {
    /// System32 from the OS and the folder of the current executable.
    pub fn for_this_process() -> Result<Self, String> {
        let system32 = vendor::system32().map_err(|e| e.to_string())?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let dir = exe
            .parent()
            .and_then(|p| p.to_str())
            .ok_or("the executable folder is not valid Unicode")?;
        Ok(Self {
            system32,
            install_dir: dir.strip_prefix("\\\\?\\").unwrap_or(dir).to_owned(),
            settle_ms: 1000,
        })
    }
}

/// Replaces the user-profile prefix of `text` (ASCII case-insensitive) with `%USERPROFILE%`.
pub fn redact_profile(text: &str, profile: Option<&str>) -> String {
    let Some(profile) = profile.filter(|p| p.len() > 3) else {
        return text.to_owned();
    };
    let lower = text.to_ascii_lowercase();
    let needle = profile.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut rest = 0;
    while let Some(at) = lower.get(rest..).and_then(|l| l.find(&needle)) {
        let start = rest + at;
        out.push_str(text.get(rest..start).unwrap_or(""));
        out.push_str("%USERPROFILE%");
        rest = start + needle.len();
    }
    out.push_str(text.get(rest..).unwrap_or(""));
    out
}

/// The PnP device instance id cut to its enumerator and hardware id (`PCI\VEN_1002&DEV_7550&...`); the
/// instance part (bus location, possibly a serial for other buses) is dropped.
pub fn pnp_hardware_id(pnp: &str) -> String {
    pnp.split('\\')
        .take(2)
        .collect::<Vec<_>>()
        .join("\\")
        .to_ascii_uppercase()
}

fn refusal_json(r: &Refusal, profile: Option<&str>) -> Json {
    obj([
        ("ok", false.into()),
        ("class", format!("{:?}", r.class()).into()),
        ("reason", redact_profile(&r.to_string(), profile).into()),
    ])
}

fn code_json<T: Into<Json>>(r: Result<T, i32>) -> Json {
    match r {
        Ok(v) => v.into(),
        Err(code) => obj([("adlx_result", code.into())]),
    }
}

/// Verification of one runtime without loading it.
fn verify_file(
    path: &str,
    window: &SignerWindow<'_>,
    profile: Option<&str>,
) -> (Json, Option<vendor::VerifiedFile>) {
    match vendor::verify_window(path, window, Links::DriverStore, vendor::unix_now()) {
        Ok((held, build)) => {
            let (version, audited) = match build {
                Build::Audited { version } => (version.to_string(), true),
                Build::Unaudited { version, .. } => (version.to_string(), false),
            };
            let json = obj([
                ("ok", true.into()),
                (
                    "links",
                    Json::from(held.other_names().len().saturating_add(1)),
                ),
                (
                    "other_names",
                    held.other_names()
                        .iter()
                        .map(|n| redact_profile(n, profile))
                        .collect::<Vec<_>>()
                        .into(),
                ),
                ("version", version.into()),
                ("audited_build", audited.into()),
                ("signature", "catalog".into()),
                ("signer", window.signer.into()),
            ]);
            (json, Some(held))
        }
        Err(r) => (refusal_json(&r, profile), None),
    }
}

/// D3DKMT facts of one hardware adapter.
struct Kmt {
    hardware_id: String,
    instance: String,
    dedicated_video: Option<u64>,
    resident: Option<u64>,
}

fn kmt_adapters() -> Vec<Kmt> {
    let Ok(adapters) = d3dkmt::adapters() else {
        return Vec::new();
    };
    adapters
        .iter()
        .filter(|a| a.adapter_type().is_ok_and(d3dkmt::is_hardware_render))
        .filter_map(|a| {
            let key = a.pnp_key(0).ok()?;
            let instance = d3dkmt::instance_id_from_key(&key).to_ascii_uppercase();
            let resident = a.statistics().ok().map(|s| {
                (0..s.segments)
                    .filter_map(|i| a.segment_statistics(i).ok())
                    .filter(|s| !s.aperture)
                    .map(|s| s.bytes_resident)
                    .fold(0u64, u64::saturating_add)
            });
            Some(Kmt {
                hardware_id: pnp_hardware_id(&instance),
                instance,
                dedicated_video: a.segment_sizes().ok().map(|s| s.dedicated_video),
                resident,
            })
        })
        .collect()
}

fn comparison_json(c: &vram::Comparison) -> Json {
    obj([
        ("reference_bytes", c.reference.into()),
        ("as_mib_bytes", c.as_mib.into()),
        ("as_mb_bytes", c.as_mb.into()),
        ("error_mib", c.error_mib.into()),
        ("error_mb", c.error_mb.into()),
        ("unit", c.unit.as_str().into()),
    ])
}

fn support_json(s: &[MetricSupport]) -> Json {
    Json::Arr(
        s.iter()
            .map(|m| {
                let unit = adlx::METRICS
                    .iter()
                    .find(|(n, _)| *n == m.metric)
                    .map_or("", |(_, u)| u);
                obj([
                    ("metric", m.metric.into()),
                    ("unit", unit.into()),
                    (
                        "supported",
                        m.supported.map_or(
                            Json::Str("absent at this interface level".into()),
                            code_json,
                        ),
                    ),
                    (
                        "range",
                        m.range
                            .map_or(Json::Null, |r| code_json(r.map(|(lo, hi)| vec![lo, hi]))),
                    ),
                ])
            })
            .collect(),
    )
}

fn values_json(v: &[MetricValue]) -> Json {
    Json::Obj(
        v.iter()
            .map(|m| (m.metric.to_owned(), code_json(m.value)))
            .collect(),
    )
}

fn value_of(v: &[MetricValue], metric: &str) -> Option<f64> {
    v.iter()
        .find(|m| m.metric == metric)
        .and_then(|m| m.value.ok())
}

fn audit_json(
    stage: &str,
    install_dir: &str,
    verified: &[&str],
    profile: Option<&str>,
) -> (Json, bool) {
    match vendor::audit_modules(install_dir, verified) {
        Ok(modules) => (
            obj([
                ("stage", stage.into()),
                ("ok", true.into()),
                ("modules", Json::from(modules.len())),
            ]),
            true,
        ),
        Err(r) => {
            let mut j = refusal_json(&r, profile);
            if let Json::Obj(pairs) = &mut j {
                pairs.insert(0, ("stage".to_owned(), stage.into()));
            }
            (j, false)
        }
    }
}

/// Runs the dump and returns the JSON document. Never panics on a missing or refused runtime.
pub fn run(opts: &Options) -> Json {
    let profile = std::env::var("USERPROFILE").ok();
    let profile = profile.as_deref();
    let adlx_path = format!("{}\\{}", opts.system32, pins::ADLX_DLL);
    let adl_path = format!("{}\\{}", opts.system32, pins::ADL_DLL);
    let (adl_json, adl_held) = verify_file(&adl_path, &pins::WINDOW_ADL, profile);
    drop(adl_held);
    let (adlx_file, adlx_held) = verify_file(&adlx_path, &pins::WINDOW_ADLX, profile);
    let kmt = kmt_adapters();
    let adlx = match adlx_held {
        None => obj([
            ("available", false.into()),
            ("reason", "the runtime was not verified (see files)".into()),
        ]),
        Some(held) => run_adlx(held, &adlx_path, &kmt, opts, profile),
    };
    obj([
        ("schema", "perfy-adlx-dump/1".into()),
        ("milestone", "M0b.6".into()),
        (
            "files",
            obj([(pins::ADLX_DLL, adlx_file), (pins::ADL_DLL, adl_json)]),
        ),
        ("adlx", adlx),
        (
            "adl",
            obj([
                ("loaded", false.into()),
                (
                    "reason",
                    "no ADL PMLog FFI yet: it is written from AMD's MIT ADL headers (SG3a-06), not fetched in this track"
                        .into(),
                ),
            ]),
        ),
        (
            "d3dkmt",
            Json::Arr(
                kmt.iter()
                    .map(|k| {
                        obj([
                            ("hardware_id", k.hardware_id.as_str().into()),
                            ("dedicated_video_bytes", k.dedicated_video.into()),
                            ("resident_local_bytes", k.resident.into()),
                        ])
                    })
                    .collect(),
            ),
        ),
    ])
}

fn run_adlx(
    held: vendor::VerifiedFile,
    path: &str,
    kmt: &[Kmt],
    opts: &Options,
    profile: Option<&str>,
) -> Json {
    let unavailable = |stage: &str, why: Json| {
        obj([
            ("available", false.into()),
            ("stage", stage.into()),
            ("reason", why),
        ])
    };
    if let Err(r) = vendor::preload_vc_runtime(&VC_RUNTIME) {
        return unavailable("vc-runtime", refusal_json(&r, profile));
    }
    let module = match held.load() {
        Ok(m) => m,
        Err(r) => return unavailable("load", refusal_json(&r, profile)),
    };
    let verified = [path];
    let mut audits = Vec::new();
    let (a, ok) = audit_json("after-load", &opts.install_dir, &verified, profile);
    audits.push(a);
    if !ok {
        return obj([
            ("available", false.into()),
            ("stage", "module-audit".into()),
            ("audits", Json::Arr(audits)),
        ]);
    }
    let session = match Session::start(module) {
        Ok(s) => s,
        Err(e) => {
            // A failed ADLXInitialize ran vendor code too: audit after it as after a successful one
            // (SG3B-F01, BC-31).
            let (a, _) = audit_json("after-initialize", &opts.install_dir, &verified, profile);
            audits.push(a);
            return obj([
                ("available", false.into()),
                ("stage", "initialize".into()),
                ("reason", e.to_string().into()),
                ("audits", Json::Arr(audits)),
            ]);
        }
    };
    let (a, ok) = audit_json("after-initialize", &opts.install_dir, &verified, profile);
    audits.push(a);
    if !ok {
        drop(session);
        return obj([
            ("available", false.into()),
            ("stage", "module-audit".into()),
            ("audits", Json::Arr(audits)),
        ]);
    }
    std::thread::sleep(std::time::Duration::from_millis(opts.settle_ms));
    let body = adlx_queries(&session, kmt);
    let (a, _) = audit_json("after-last-call", &opts.install_dir, &verified, profile);
    audits.push(a);
    let version = session.full_version().map(|v| {
        format!(
            "{}.{}.{}.{}",
            v >> 48,
            (v >> 32) & 0xFFFF,
            (v >> 16) & 0xFFFF,
            v & 0xFFFF
        )
    });
    drop(session);
    obj([
        ("available", true.into()),
        ("runtime_version", version.into()),
        (
            "requested_version",
            format!(
                "{}.{}.{}.{}",
                adlx::REQUESTED_VERSION >> 48,
                (adlx::REQUESTED_VERSION >> 32) & 0xFFFF,
                (adlx::REQUESTED_VERSION >> 16) & 0xFFFF,
                adlx::REQUESTED_VERSION & 0xFFFF
            )
            .into(),
        ),
        ("module_audits", Json::Arr(audits)),
        ("result", body),
    ])
}

fn adlx_queries(session: &Session, kmt: &[Kmt]) -> Json {
    let perf = session.performance();
    let gpus = match session.gpus() {
        Ok(g) => g,
        Err(code) => return obj([("gpus", obj([("adlx_result", code.into())]))]),
    };
    let services = match &perf {
        Ok(p) => obj([
            ("sampling_interval_ms", code_json(p.sampling_interval())),
            (
                "sampling_interval_range_ms",
                code_json(
                    p.sampling_interval_range()
                        .map(|r| vec![r.min, r.max, r.step]),
                ),
            ),
            (
                "history_size_range_s",
                code_json(p.history_size_range().map(|r| vec![r.min, r.max, r.step])),
            ),
        ]),
        Err(code) => obj([("adlx_result", (*code).into())]),
    };
    let mut gpu_json = Vec::new();
    for gpu in &gpus {
        let info = gpu.info();
        let hardware_id = info.pnp.as_deref().map(pnp_hardware_id).ok();
        let instance = info.pnp.as_deref().map(str::to_ascii_uppercase).ok();
        let k = kmt.iter().find(|k| Some(&k.instance) == instance.as_ref());
        let mut fields = vec![
            ("name".to_owned(), code_json(info.name.clone())),
            ("vendor_id".to_owned(), code_json(info.vendor_id.clone())),
            ("device_id".to_owned(), code_json(info.device_id.clone())),
            (
                "revision_id".to_owned(),
                code_json(info.revision_id.clone()),
            ),
            ("type".to_owned(), code_json(info.gpu_type)),
            ("hardware_id".to_owned(), hardware_id.into()),
            ("d3dkmt_match".to_owned(), k.is_some().into()),
            ("total_vram_mb".to_owned(), code_json(info.total_vram_mb)),
            ("vram_type".to_owned(), code_json(info.vram_type.clone())),
        ];
        if let (Ok(mb), Some(bytes)) = (info.total_vram_mb, k.and_then(|k| k.dedicated_video)) {
            fields.push((
                "total_vram_vs_d3dkmt_dedicated".to_owned(),
                comparison_json(&vram::compare(mb.into(), bytes)),
            ));
        }
        if let Ok(p) = &perf {
            match p.support(gpu) {
                Ok((s, level)) => {
                    fields.push(("support_level".to_owned(), i32::from(level).into()));
                    fields.push(("support".to_owned(), support_json(&s)));
                }
                Err(code) => {
                    fields.push(("support".to_owned(), obj([("adlx_result", code.into())])))
                }
            }
            let resident_before = k.and_then(|k| k.resident);
            match p.current(gpu) {
                Ok((stamp, values, level)) => {
                    fields.push(("metrics_level".to_owned(), i32::from(level).into()));
                    fields.push(("sample_timestamp_ms".to_owned(), stamp.into()));
                    fields.push(("sample".to_owned(), values_json(&values)));
                    if let (Some(used), Some(bytes)) =
                        (value_of(&values, "GPUVRAM"), resident_before)
                        && used >= 0.0
                    {
                        fields.push((
                            "used_vram_vs_d3dkmt_resident".to_owned(),
                            comparison_json(&vram::compare(used as u64, bytes)),
                        ));
                    }
                }
                Err(code) => {
                    fields.push(("sample".to_owned(), obj([("adlx_result", code.into())])))
                }
            }
        }
        gpu_json.push(Json::Obj(fields));
    }
    obj([("services", services), ("gpus", Json::Arr(gpu_json))])
}

/// The ADL PMLog dump (M4a.7, sensors.md §5.5): `atiadlxx.dll` verified like ADLX (driver-store link rule, catalog
/// signer and version window), loaded after the VC runtime, audited after loading and after
/// `ADL2_Main_Control_Create`; then per GPU (ADL lists one entry per display output; entries are grouped by PnP id)
/// the PMLog sensors the driver marks supported, with one value each (`ADL2_New_QueryPMLogData_Get`, read-only).
/// Never panics on a missing or refused runtime.
pub fn run_adl(opts: &Options) -> Json {
    let profile = std::env::var("USERPROFILE").ok();
    let profile = profile.as_deref();
    let path = format!("{}\\{}", opts.system32, pins::ADL_DLL);
    let (file, held) = verify_file(&path, &pins::WINDOW_ADL, profile);
    let adl = match held {
        None => obj([
            ("available", false.into()),
            ("reason", "the runtime was not verified (see file)".into()),
        ]),
        Some(held) => run_adl_session(held, &path, opts, profile),
    };
    obj([
        ("schema", "perfy-adl-dump/1".into()),
        ("milestone", "M4a.7".into()),
        ("file", obj([(pins::ADL_DLL, file)])),
        ("adl", adl),
    ])
}

fn run_adl_session(
    held: vendor::VerifiedFile,
    path: &str,
    opts: &Options,
    profile: Option<&str>,
) -> Json {
    let unavailable = |stage: &str, why: Json| {
        obj([
            ("available", false.into()),
            ("stage", stage.into()),
            ("reason", why),
        ])
    };
    if let Err(r) = vendor::preload_vc_runtime(&VC_RUNTIME) {
        return unavailable("vc-runtime", refusal_json(&r, profile));
    }
    let module = match held.load() {
        Ok(m) => m,
        Err(r) => return unavailable("load", refusal_json(&r, profile)),
    };
    let verified = [path];
    let mut audits = Vec::new();
    let (a, ok) = audit_json("after-load", &opts.install_dir, &verified, profile);
    audits.push(a);
    if !ok {
        return obj([
            ("available", false.into()),
            ("stage", "module-audit".into()),
            ("audits", Json::Arr(audits)),
        ]);
    }
    let session = match crate::adl::Session::start(module) {
        Ok(s) => s,
        Err(e) => return unavailable("create", e.to_string().into()),
    };
    let (a, ok) = audit_json("after-create", &opts.install_dir, &verified, profile);
    audits.push(a);
    if !ok {
        drop(session);
        return obj([
            ("available", false.into()),
            ("stage", "module-audit".into()),
            ("audits", Json::Arr(audits)),
        ]);
    }
    std::thread::sleep(std::time::Duration::from_millis(opts.settle_ms));
    let adapters = match session.adapters() {
        Ok(a) => a,
        Err(code) => {
            return obj([
                ("available", true.into()),
                ("module_audits", Json::Arr(audits)),
                ("adapters", obj([("adl_status", code.into())])),
            ]);
        }
    };
    // One GPU per PCI location; its first entry carries the device's own PnP instance id (the others, one per
    // further display output, add a suffix).
    let mut gpus: Vec<(String, String, Vec<crate::adl::Adapter>)> = Vec::new();
    for a in adapters {
        let at = (a.bus, a.device, a.function);
        match gpus.iter_mut().find(|(_, _, e)| {
            e.first()
                .is_some_and(|f| (f.bus, f.device, f.function) == at)
        }) {
            Some((_, _, entries)) => entries.push(a),
            None => gpus.push((a.pnp.clone(), a.name.clone(), vec![a])),
        }
    }
    let mut gpu_json = Vec::new();
    for (pnp, name, entries) in &gpus {
        let first = entries.first().map_or(-1, |e| e.index);
        let pmlog = match session.pmlog(first) {
            Ok(sensors) => obj([
                ("supported_count", Json::from(sensors.len())),
                (
                    "sensors",
                    Json::Arr(
                        sensors
                            .iter()
                            .map(|s| {
                                obj([
                                    ("code", Json::from(s.code)),
                                    (
                                        "name",
                                        crate::adl::sensor_name(s.code).unwrap_or("unnamed").into(),
                                    ),
                                    ("value", s.value.into()),
                                ])
                            })
                            .collect(),
                    ),
                ),
            ]),
            Err(code) => obj([("adl_status", code.into())]),
        };
        gpu_json.push(obj([
            ("name", name.as_str().into()),
            ("hardware_id", pnp_hardware_id(pnp).into()),
            (
                "vendor_id",
                entries.first().map_or(0, |e| e.vendor_id).into(),
            ),
            ("adapter_entries", Json::from(entries.len())),
            ("pmlog", pmlog),
        ]));
    }
    let (a, _) = audit_json("after-last-call", &opts.install_dir, &verified, profile);
    audits.push(a);
    let has_query = session.has_pmlog_query();
    drop(session);
    obj([
        ("available", true.into()),
        ("pmlog_query_exported", has_query.into()),
        ("module_audits", Json::Arr(audits)),
        ("gpus", Json::Arr(gpu_json)),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_testkit::TestDir;

    #[test]
    fn the_profile_prefix_is_redacted_whatever_its_case() {
        assert_eq!(
            redact_profile(
                "C:\\Users\\Someone\\git\\a.dll and c:\\users\\someone\\b",
                Some("C:\\Users\\Someone")
            ),
            "%USERPROFILE%\\git\\a.dll and %USERPROFILE%\\b"
        );
        assert_eq!(
            redact_profile("C:\\Windows\\x", Some("C:\\Users\\Someone")),
            "C:\\Windows\\x"
        );
        assert_eq!(redact_profile("C:\\x", None), "C:\\x");
    }

    #[test]
    fn pnp_strings_keep_only_the_enumerator_and_hardware_id() {
        assert_eq!(
            pnp_hardware_id("PCI\\VEN_1002&DEV_7550&SUBSYS_00000000&REV_C0\\4&1A2B3C&0&0019"),
            "PCI\\VEN_1002&DEV_7550&SUBSYS_00000000&REV_C0"
        );
        assert_eq!(pnp_hardware_id("pci\\ven_1002"), "PCI\\VEN_1002");
    }

    /// On a machine without the runtime (here: a folder without the DLLs standing in for System32), the
    /// dump records the refusal and ends normally, without loading anything.
    #[test]
    fn os_a_missing_runtime_ends_the_dump_cleanly() {
        let dir = TestDir::new("adlx-missing");
        let folder = std::fs::canonicalize(dir.path()).unwrap();
        let folder = folder.to_str().unwrap();
        let opts = Options {
            system32: folder.strip_prefix("\\\\?\\").unwrap_or(folder).to_owned(),
            install_dir: String::new(),
            settle_ms: 0,
        };
        let text = run(&opts).render();
        assert!(text.contains("\"available\": false"), "{text}");
        assert!(!perfy_win::dll::is_loaded(pins::ADLX_DLL));
    }
}
