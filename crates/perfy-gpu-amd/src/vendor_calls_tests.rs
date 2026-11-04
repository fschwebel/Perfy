//! N4-GPUCAP-07 (BC-2630, DEC-107, AGENTS.md section 6): this crate calls only getters of ADLX and ADL, nothing
//! that writes to the GPU. The vtables it holds also expose writers (`SetPowerLimit` and `SetTDCLimit` sit next to
//! the power-limit getters, `ResetToFactory` in the tuning services), and an ADL export is one name away from
//! another, so without this scan only review would keep the rule. The scan reads the production code of every
//! source and example of the crate (test items left out up to their own end, comments and literal texts blanked),
//! lists each vendor entry point it names and fails on any outside [`ALLOWED`]: a new one needs a deliberate change
//! of this list and its review.

use crate::source_scan_tests::{blanked, without_test_items};

/// Every vendor entry point the production code names: the ADLX vtable slots (`amd-adlx` and `ext` vtables) and
/// the ADLX and ADL exports resolved by name. Getters, the reference release, the interface query, and the start
/// and end of each runtime; nothing that sets, resets, starts or applies.
const ALLOWED: &[&str] = &[
    // ADLX exports (`adlx::Session::start`, its `Drop`).
    "ADLXQueryFullVersion",
    "ADLXInitialize",
    "ADLXTerminate",
    // IADLXSystem.
    "GetGPUs",
    "GetPerformanceMonitoringServices",
    "GetGPUTuningServices",
    // IADLXInterface, the base of every object.
    "QueryInterface",
    "Release",
    // IADLXGPUList.
    "Size",
    "At_GPUList",
    // IADLXGPU.
    "Name",
    "VendorId",
    "DeviceId",
    "RevisionId",
    "Type",
    "TotalVRAM",
    "VRAMType",
    "PNPString",
    // IADLXPerformanceMonitoringServices.
    "GetSamplingIntervalRange",
    "GetSamplingInterval",
    "GetMaxPerformanceMetricsHistorySizeRange",
    "GetSupportedGPUMetrics",
    "GetCurrentGPUMetrics",
    // IADLXGPUMetricsSupport and its extensions 1 to 3 (`ext`).
    "IsSupportedGPUUsage",
    "GetGPUUsageRange",
    "IsSupportedGPUClockSpeed",
    "GetGPUClockSpeedRange",
    "IsSupportedGPUVRAMClockSpeed",
    "GetGPUVRAMClockSpeedRange",
    "IsSupportedGPUTemperature",
    "GetGPUTemperatureRange",
    "IsSupportedGPUHotspotTemperature",
    "GetGPUHotspotTemperatureRange",
    "IsSupportedGPUPower",
    "GetGPUPowerRange",
    "IsSupportedGPUTotalBoardPower",
    "GetGPUTotalBoardPowerRange",
    "IsSupportedGPUFanSpeed",
    "GetGPUFanSpeedRange",
    "IsSupportedGPUVRAM",
    "GetGPUVRAMRange",
    "IsSupportedGPUVoltage",
    "GetGPUVoltageRange",
    "IsSupportedGPUIntakeTemperature",
    "GetGPUIntakeTemperatureRange",
    "IsSupportedGPUMemoryTemperature",
    "GetGPUMemoryTemperatureRange",
    "IsSupportedNPUFrequency",
    "GetNPUFrequencyRange",
    "IsSupportedNPUActivityLevel",
    "GetNPUActivityLevelRange",
    "IsSupportedGPUSharedMemory",
    "GetGPUSharedMemoryRange",
    "IsSupportedGPUFanDuty",
    "GetGPUFanDutyRange",
    // IADLXGPUMetrics and its extensions 1 to 3.
    "TimeStamp",
    "GPUUsage",
    "GPUClockSpeed",
    "GPUVRAMClockSpeed",
    "GPUTemperature",
    "GPUHotspotTemperature",
    "GPUPower",
    "GPUTotalBoardPower",
    "GPUFanSpeed",
    "GPUVRAM",
    "GPUVoltage",
    "GPUIntakeTemperature",
    "GPUMemoryTemperature",
    "NPUFrequency",
    "NPUActivityLevel",
    "GPUSharedMemory",
    "GPUFanDuty",
    // IADLXGPUTuningServices and IADLXManualPowerTuning (#79): support, range and current value only.
    "IsSupportedManualPowerTuning",
    "GetManualPowerTuning",
    "GetPowerLimitRange",
    "GetPowerLimit",
    // ADL exports (`adl::Session::start`, its `Drop`).
    "ADL2_Main_Control_Create",
    "ADL2_Main_Control_Destroy",
    "ADL2_Adapter_NumberOfAdapters_Get",
    "ADL2_Adapter_AdapterInfo_Get",
    "ADL2_New_QueryPMLogData_Get",
];

/// The macro metavariables through which a slot is called: `$is` and `$range` of `support!`, `$get` of `value!`,
/// whose slot arguments the scan reads at each invocation ([`MACROS`]).
const SLOT_METAVARIABLES: [&str; 3] = ["$is", "$range", "$get"];

/// The macros that call slots named by their arguments: the invocation text, its argument count and the slot
/// positions.
const MACROS: [(&str, usize, &[usize]); 2] = [("support!(", 6, &[4, 5]), ("value!(", 6, &[4])];

/// Words of the vendor APIs' writers: no allowed entry point contains one.
const WRITER_WORDS: [&str; 10] = [
    "Set",
    "Reset",
    "Start",
    "Stop",
    "Enable",
    "Disable",
    "Apply",
    "Write",
    "Register",
    "Unregister",
];

/// The files of the crate that are test code as a whole (declared under `#[cfg(test)]` in `lib.rs`).
const TEST_ONLY: [&str; 2] = ["src/source_scan_tests.rs", "src/vendor_calls_tests.rs"];

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whether `text` starts at `s[i]`.
fn at(s: &[char], i: usize, text: &str) -> bool {
    text.chars()
        .enumerate()
        .all(|(k, c)| s.get(i + k) == Some(&c))
}

/// The identifier that starts at `s[i]`.
fn ident(s: &[char], i: usize) -> String {
    s.iter().skip(i).take_while(|c| is_ident(**c)).collect()
}

/// The rest of the line from `s[i]`, for messages.
fn line(s: &[char], i: usize) -> String {
    s.iter().skip(i).take_while(|c| **c != '\n').collect()
}

/// The top-level arguments of a call whose text starts at `s[i]`, after its `(`, trimmed (a blanked literal
/// reads as an empty argument; a trailing comma adds none).
fn arguments(s: &[char], i: usize) -> Vec<String> {
    let mut args = vec![String::new()];
    let mut depth = 0usize;
    for c in s.iter().skip(i) {
        match c {
            ')' | ']' | '}' if depth == 0 => break,
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                args.push(String::new());
                continue;
            }
            _ => {}
        }
        args.last_mut().unwrap().push(*c);
    }
    let mut args: Vec<String> = args.into_iter().map(|a| a.trim().to_owned()).collect();
    if args.last().is_some_and(String::is_empty) {
        args.pop();
    }
    args
}

/// The vendor entry points that the production code of `src` names, and the call forms the scan cannot follow:
/// - each field access whose name starts with an upper-case letter, `(vt.Slot)(...)` or `vt.Slot` taken as a
///   value (this crate's own fields and methods are snake_case; `..CONST` is a range, not a field);
/// - each slot reached through a macro metavariable (`.$is`), as `$is`;
/// - the slot arguments of each [`MACROS`] invocation;
/// - each `c"..."` literal, the names the export helpers resolve; every call of a helper `export` must pass one,
///   and `proc_address` may be called only by the helpers (with their `name` parameter).
fn entry_points(src: &str) -> (Vec<String>, Vec<String>) {
    let production = without_test_items(src);
    // One character of `code` (comments and literal texts blanked) per character of `named` (comments blanked).
    let code: Vec<char> = blanked(&production, true).chars().collect();
    let named: Vec<char> = blanked(&production, false).chars().collect();
    let (mut found, mut problems) = (Vec::new(), Vec::new());
    for (i, c) in code.iter().enumerate() {
        let starts_name = i == 0 || !is_ident(code[i - 1]);
        if *c == '.' && (i == 0 || code[i - 1] != '.') {
            match code.get(i + 1) {
                Some('$') => found.push(format!("${}", ident(&code, i + 2))),
                Some(f) if f.is_ascii_uppercase() => found.push(ident(&code, i + 1)),
                _ => {}
            }
        }
        for (name, count, slots) in MACROS {
            if starts_name && at(&code, i, name) {
                let args = arguments(&code, i + name.chars().count());
                if args.len() == count {
                    found.extend(slots.iter().map(|p| args[*p].clone()));
                } else {
                    problems.push(format!("{name} with {args:?}"));
                }
            }
        }
        // A `c"..."` literal is blanked in `code`; `named` keeps it (a `c"` inside another literal is escaped).
        if (i == 0 || !is_ident(named[i - 1])) && at(&named, i, "c\"") {
            found.push(
                named
                    .iter()
                    .skip(i + 2)
                    .take_while(|c| **c != '"')
                    .collect(),
            );
        }
        if starts_name && at(&code, i, "export(") && !at(&named, i, "export(&module, c\"") {
            problems.push(format!(
                "an export resolved by a name that is not a c\"...\" literal: {}",
                line(&named, i)
            ));
        }
        if starts_name && at(&code, i, "proc_address(") && !at(&code, i, "proc_address(name)") {
            problems.push(format!(
                "proc_address called outside the export helpers: {}",
                line(&named, i)
            ));
        }
    }
    (found, problems)
}

/// The `.rs` files of `dir` under the crate root, with their text.
fn sources(dir: &str) -> Vec<(String, String)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(dir);
    let mut files: Vec<(String, String)> = std::fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "rs"))
        .map(|p| {
            let name = format!("{dir}/{}", p.file_name().unwrap().to_string_lossy());
            (name, std::fs::read_to_string(&p).unwrap())
        })
        .collect();
    files.sort();
    files
}

/// N4-GPUCAP-07: the production code of `src` and `examples` names exactly the entry points of [`ALLOWED`] (each
/// one used, none a writer), reaches slots through macros only by [`SLOT_METAVARIABLES`], and resolves exports
/// only by `c"..."` literals.
#[test]
fn only_the_listed_adlx_and_adl_getters_are_called() {
    for name in ALLOWED {
        for word in WRITER_WORDS {
            assert!(!name.contains(word), "{name}: a writer ({word})");
        }
    }
    let lib = include_str!("lib.rs");
    for file in TEST_ONLY {
        let module = file.trim_start_matches("src/").trim_end_matches(".rs");
        assert!(
            lib.contains(&format!("#[cfg(test)]\nmod {module};")),
            "{file} is not a test-only module of lib.rs"
        );
    }
    let files: Vec<(String, String)> = sources("src")
        .into_iter()
        .chain(sources("examples"))
        .filter(|(n, _)| !TEST_ONLY.contains(&n.as_str()))
        .collect();
    let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
    assert!(
        names.contains(&"src/adlx.rs") && names.contains(&"src/adl.rs") && names.len() >= 10,
        "{names:?}"
    );
    let mut seen: Vec<String> = Vec::new();
    for (file, src) in &files {
        let (found, problems) = entry_points(src);
        assert!(problems.is_empty(), "{file}: {problems:?}");
        for e in found {
            if e.starts_with('$') {
                assert!(
                    SLOT_METAVARIABLES.contains(&e.as_str()),
                    "{file}: a slot called through {e}: read the macro's slot arguments (MACROS)"
                );
            } else {
                assert!(
                    ALLOWED.contains(&e.as_str()),
                    "{file}: {e} is not an allowed ADLX or ADL entry point (DEC-107: getters only)"
                );
            }
            if !seen.contains(&e) {
                seen.push(e);
            }
        }
    }
    for name in ALLOWED {
        assert!(
            seen.iter().any(|e| e == name),
            "{name} is no longer named: remove it from ALLOWED"
        );
    }
}

/// The scan sees each form of a writer call: a slot called or taken as a value, a slot argument of `support!`,
/// a slot reached through a new macro's metavariable, an export by a `c"..."` literal, and the export helper or
/// `proc_address` with another name; a doc comment or a message naming a writer is not a call.
#[test]
fn the_scan_sees_every_form_of_a_writer_call() {
    let writer = "fn w(vt: &V) {\n    let r = unsafe { (vt.SetPowerLimit)(this, 0) };\n    let f = vt.ResetToFactory;\n    \
                  support!(o, v, t, \"X\", IsSupportedX, SetXRange);\n}\nconst N: &CStr = c\"ADL2_Overdrive8_Setting_Set\";\n\
                  macro_rules! m {\n    ($v:expr, $s:ident) => {\n        ($v.$s)(0)\n    };\n}\n\
                  /// (vt.SetTDCLimit)(this, 0) in a comment\nfn d() { log(\"vt.SetTDCLimit\"); }\n";
    let (found, problems) = entry_points(writer);
    assert!(problems.is_empty(), "{problems:?}");
    for name in [
        "SetPowerLimit",
        "ResetToFactory",
        "SetXRange",
        "ADL2_Overdrive8_Setting_Set",
        "$s",
    ] {
        assert!(found.iter().any(|e| e == name), "{name} in {found:?}");
        assert!(!ALLOWED.contains(&name), "{name}");
    }
    assert!(!found.iter().any(|e| e == "SetTDCLimit"), "{found:?}");
    for bypass in [
        "fn b(n: &CStr) { unsafe { export(&module, n) } }\n",
        "fn b(m: &M) { m.proc_address(c\"ADL2_X\"); }\n",
        "fn b() { support!(o, v, t, \"X\", IsSupportedX); }\n",
    ] {
        assert_eq!(entry_points(bypass).1.len(), 1, "{bypass}");
    }
}
