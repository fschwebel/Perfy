//! The lint rules (architecture.md §7.1, §7.4, §7.8; gate checklist SG2-17 to SG2-32). Each rule is a pure
//! function over the loaded package and names what it found. The expectations are written out here, from the
//! design, independently of `installer/perfy.wxs`, so a change of the source that the design does not allow
//! fails even before the golden diff is reviewed.

use super::model::Package;
use super::plan;
use perfy_win::msi::Field;
use std::collections::BTreeSet;

/// The tables the package consists of; any other table is a problem.
pub const EXPECTED_TABLES: [&str; 36] = [
    "AdminExecuteSequence",
    "AdminUISequence",
    "AdvtExecuteSequence",
    "AppSearch",
    "Binary",
    "Component",
    // DEC-79 / DEC-114: the setup dialogs ([`ui`]).
    "Control",
    "ControlCondition",
    "ControlEvent",
    "CustomAction",
    "Dialog",
    "Directory",
    "DrLocator",
    "EventMapping",
    "Feature",
    "FeatureComponents",
    "File",
    "Icon",
    "InstallExecuteSequence",
    "InstallUISequence",
    "LaunchCondition",
    // Created by the FilesInUse dialog's list (which the engine fills); it must stay empty.
    "ListBox",
    "Media",
    "MsiFileHash",
    "MsiLockPermissionsEx",
    "MsiServiceConfig",
    "Property",
    "RegLocator",
    "Registry",
    "ServiceControl",
    "ServiceInstall",
    "Shortcut",
    "Signature",
    "TextStyle",
    "Upgrade",
    "_Validation",
];

/// Tables named by the design as forbidden (MSI-C14 and §7.1), reported with that reason.
pub const FORBIDDEN_TABLES: [&str; 22] = [
    "Class",
    "ProgId",
    "Extension",
    "Verb",
    "MIME",
    "TypeLib",
    "AppId",
    "SelfReg",
    "PublishComponent",
    "Environment",
    "IniFile",
    "RemoveIniFile",
    "MoveFile",
    "DuplicateFile",
    "MsiPatchCertificate",
    "LockPermissions",
    "MsiEmbeddedUI",
    "MsiEmbeddedChainer",
    "MsiServiceConfigFailureActions",
    "CreateFolder",
    "Condition",
    "RemoveFile",
];

/// The message of the error action that refuses a feature change without `PERFY_RECONFIGURE="1"` (M4b.10).
pub const UNRECONFIGURED_CHANGE_MESSAGE: &str = "Perfy's features change only in an administrator's feature change with PERFY_RECONFIGURE=1 and without REINSTALL; the hardware broker also needs the SDK folder.";

/// A custom action as authored: name, type, source, target.
pub struct Action {
    pub name: &'static str,
    pub kind: i32,
    pub source: &'static str,
    pub target: &'static str,
}

/// The one Icon table row (M5.9): Apps and features (`ARPPRODUCTICON`) and the Start-menu shortcut use it.
pub const ICON: &str = "perfy.ico";

/// Type 3073: DLL from the Binary table (1), in-script (1024), no impersonation (2048).
pub const DEFERRED: i32 = 3073;
/// Type 3329: as above, rollback-only (256).
pub const ROLLBACK: i32 = 3329;
/// Type 3585: as above, commit-only (512).
pub const COMMIT: i32 = 3585;
/// Type 51: set a property from formatted text.
pub const SET_PROPERTY: i32 = 51;
/// Type 19: display an error and end the installation (no code runs).
pub const ERROR_ACTION: i32 = 19;
/// The message of the error action that refuses the removal of Core alone (C1-F03).
pub const CORE_REMOVAL_MESSAGE: &str =
    "Perfy's core feature cannot be removed on its own; uninstall Perfy instead.";

const fn dll(name: &'static str, kind: i32) -> Action {
    Action {
        name,
        kind,
        source: "PerfySetup",
        target: name,
    }
}

/// Every row of the CustomAction table.
pub const ACTIONS: [Action; 21] = [
    dll("PerfyConfigure", DEFERRED),
    dll("PerfyConfigureRollback", ROLLBACK),
    dll("PerfyFrameTimingOn", DEFERRED),
    dll("PerfyFrameTimingOnRollback", ROLLBACK),
    dll("PerfyFrameTimingOff", DEFERRED),
    dll("PerfyFrameTimingOffRollback", ROLLBACK),
    dll("PerfyBrokerOnRollback", ROLLBACK),
    dll("PerfyBrokerOn", DEFERRED),
    dll("PerfyBrokerOffRollback", ROLLBACK),
    dll("PerfyBrokerOff", DEFERRED),
    dll("PerfyUnconfigure", DEFERRED),
    dll("PerfyUnconfigureRollback", ROLLBACK),
    dll("PerfyPurge", COMMIT),
    dll("PerfyCommit", COMMIT),
    Action {
        name: "SetPerfyConfigure",
        kind: SET_PROPERTY,
        source: "PerfyConfigure",
        target: "v=1;root=[CommonAppDataFolder]Perfy;install=[INSTALLFOLDER];reader=[READER_SID]",
    },
    // SG3b-10: RMSDK_DIR reaches only PerfyBrokerOn, which accepts the pinned SDK folder only.
    Action {
        name: "SetPerfyBrokerOn",
        kind: SET_PROPERTY,
        source: "PerfyBrokerOn",
        target: RMSDK_SETTER,
    },
    Action {
        name: "SetPerfyPurge",
        kind: SET_PROPERTY,
        source: "PerfyPurge",
        target: "v=1;root=[CommonAppDataFolder]Perfy",
    },
    Action {
        name: "SetPerfyCommitRemove",
        kind: SET_PROPERTY,
        source: "PerfyCommit",
        target: "v=1;remove=1",
    },
    Action {
        name: "SetPerfyCommitKeep",
        kind: SET_PROPERTY,
        source: "PerfyCommit",
        target: "v=1;remove=0",
    },
    Action {
        name: "PerfyRefuseCoreRemoval",
        kind: ERROR_ACTION,
        source: "",
        target: CORE_REMOVAL_MESSAGE,
    },
    Action {
        name: "PerfyRefuseUnreconfiguredChange",
        kind: ERROR_ACTION,
        source: "",
        target: UNRECONFIGURED_CHANGE_MESSAGE,
    },
];

/// The one place the properties `RMSDK_DIR` and `PAWNIO_DIR` (M9.12) may appear in the package: the
/// CustomActionData of `PerfyBrokerOn`.
pub const RMSDK_SETTER: &str = "v=1;rmsdk=[RMSDK_DIR];pawnio=[PAWNIO_DIR]";
/// The properties only that setter may name.
pub const VALIDATED_PROPERTIES: [&str; 2] = ["RMSDK_DIR", "PAWNIO_DIR"];

/// The InstallExecuteSequence condition of every custom action (never on repair: each one requires a first
/// install, an admin reconfiguration without REINSTALL, or a real uninstall that is not the removal of the old
/// product during a major upgrade).
pub fn condition_of(action: &str) -> String {
    let uninstall = r#"REMOVE~="ALL" AND NOT UPGRADINGPRODUCTCODE"#;
    let reconfigure = r#"PERFY_RECONFIGURE="1" AND NOT REINSTALL AND NOT REMOVE~="ALL""#;
    let install_or_reconfigure = format!("(NOT Installed OR ({reconfigure}))");
    match action {
        "PerfyConfigure" | "PerfyConfigureRollback" | "SetPerfyConfigure" => "NOT Installed".into(),
        "PerfyFrameTimingOn" | "PerfyFrameTimingOnRollback" => {
            format!("(&FrameTiming=3) AND NOT (!FrameTiming=3) AND {install_or_reconfigure}")
        }
        // SG4-F08: also a new product without FrameTiming (first install, or a major upgrade that omits it).
        "PerfyFrameTimingOff" | "PerfyFrameTimingOffRollback" => format!(
            "(NOT Installed AND NOT (&FrameTiming=3)) OR ((&FrameTiming=2) AND (!FrameTiming=3) AND {reconfigure})"
        ),
        "PerfyBrokerOn" | "PerfyBrokerOnRollback" | "SetPerfyBrokerOn" => {
            format!("(&Broker=3) AND NOT (!Broker=3) AND {install_or_reconfigure}")
        }
        // SG5-F14: also a new product without Broker (a major upgrade that drops it keeps no RmsdkDir or PawnioDir).
        "PerfyBrokerOff" | "PerfyBrokerOffRollback" => format!(
            "(NOT Installed AND NOT (&Broker=3)) OR ((&Broker=2) AND (!Broker=3) AND {reconfigure})"
        ),
        "PerfyUnconfigure" | "PerfyUnconfigureRollback" | "SetPerfyCommitRemove" => {
            uninstall.into()
        }
        "PerfyPurge" | "SetPerfyPurge" => format!(r#"{uninstall} AND PERFY_PURGE="1""#),
        "PerfyCommit" => format!("NOT Installed OR ({uninstall}) OR ({reconfigure})"),
        "SetPerfyCommitKeep" => format!("NOT Installed OR ({reconfigure})"),
        // C1-F03: a maintenance run that would remove Core but is not a real uninstall.
        "PerfyRefuseCoreRemoval" => r#"Installed AND NOT REMOVE~="ALL" AND (&Core=2)"#.into(),
        // M4b.10: a maintenance feature change whose custom actions would not run (they need PERFY_RECONFIGURE, and
        // SG4-F09: no REINSTALL, so a feature change combined with a reinstall is refused too).
        "PerfyRefuseUnreconfiguredChange" => concat!(
            r#"Installed AND NOT REMOVE~="ALL" AND (NOT PERFY_RECONFIGURE="1" OR REINSTALL) AND "#,
            "(((&FrameTiming=3) AND NOT (!FrameTiming=3)) OR ((&FrameTiming=2) AND (!FrameTiming=3)) OR ",
            "((&Broker=3) AND NOT (!Broker=3)) OR ((&Broker=2) AND (!Broker=3)))"
        )
        .into(),
        _ => String::new(),
    }
}

/// Rollback twin and its deferred action (the twin must come right before it).
pub const TWINS: [(&str, &str); 6] = [
    ("PerfyConfigureRollback", "PerfyConfigure"),
    ("PerfyFrameTimingOnRollback", "PerfyFrameTimingOn"),
    ("PerfyFrameTimingOffRollback", "PerfyFrameTimingOff"),
    ("PerfyBrokerOnRollback", "PerfyBrokerOn"),
    ("PerfyBrokerOffRollback", "PerfyBrokerOff"),
    ("PerfyUnconfigureRollback", "PerfyUnconfigure"),
];

/// Text that no formatted column may contain (MSI-C16, TM-48), compared without case: environment references,
/// per-user folder properties, the source location and current directory, user-profile paths and the installing
/// user's identity (C1-F07 added the current directory and the per-user folders that were missing). Directories
/// are checked apart (the Directory table must be exactly the four of §7.1).
pub const FORBIDDEN_TEXT: [&str; 22] = [
    "[%",
    "[appdatafolder]",
    "[localappdatafolder]",
    "[tempfolder]",
    "[startupfolder]",
    "[personalfolder]",
    "[desktopfolder]",
    "[profilesfolder]",
    "[favoritesfolder]",
    "[recentfolder]",
    "[sendtofolder]",
    "[templatefolder]",
    "[mypicturesfolder]",
    "[nethoodfolder]",
    "[printhoodfolder]",
    "[sourcedir]",
    "[originaldatabase]",
    "[currentdirectory]",
    "[setupexedir]",
    "c:\\users",
    "[logonuser]",
    "[usersid]",
];

/// C1-F07: the package's streams are exactly the embedded cabinets, the custom-action DLL and the summary
/// information, and it holds no storage (an embedded transform or nested package would be a substorage).
pub fn streams(
    stream_names: &[String],
    storage_names: &[String],
    cabinets: &[String],
) -> Vec<String> {
    let mut out = Vec::new();
    let mut want: BTreeSet<String> = cabinets.iter().cloned().collect();
    want.insert("Binary.PerfySetup".to_owned());
    want.insert(format!("Icon.{ICON}"));
    want.insert("\u{5}SummaryInformation".to_owned());
    let got: BTreeSet<String> = stream_names.iter().cloned().collect();
    exact_set(&mut out, "_Streams", &got, &want);
    for storage in storage_names {
        out.push(format!("_Storages: unexpected storage {storage:?}"));
    }
    out
}

/// The long name of a `File`/`Directory` name column (`SHORT~1.EXE|long-name.exe`).
pub fn long_name(name: &str) -> String {
    name.rsplit('|').next().unwrap_or(name).to_owned()
}

/// The embedded cabinets of the Media table (`#name`), without the `#`.
pub fn embedded_cabinets(p: &Package) -> Result<Vec<String>, String> {
    p.rows("Media")
        .iter()
        .map(|r| {
            let c = p.cell("Media", r, "Cabinet");
            c.strip_prefix('#')
                .map(str::to_owned)
                .ok_or_else(|| format!("cabinet {c:?} is not embedded"))
        })
        .collect()
}

fn set_of(p: &Package, table: &str, column: &str) -> BTreeSet<String> {
    p.rows(table)
        .iter()
        .map(|r| p.cell(table, r, column))
        .collect()
}

fn names(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

fn exact_set(out: &mut Vec<String>, what: &str, got: &BTreeSet<String>, want: &BTreeSet<String>) {
    for extra in got.difference(want) {
        out.push(format!("{what}: unexpected {extra}"));
    }
    for missing in want.difference(got) {
        out.push(format!("{what}: missing {missing}"));
    }
}

fn is_guid(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 38
        && b.first() == Some(&b'{')
        && b.get(37) == Some(&b'}')
        && b.iter().skip(1).take(36).enumerate().all(|(i, &c)| {
            if [8, 13, 18, 23].contains(&i) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit() && !c.is_ascii_lowercase()
            }
        })
}

/// SG2-17: summary information.
pub fn summary(p: &Package) -> Vec<String> {
    let s = &p.summary;
    let mut out = Vec::new();
    if s.template != "x64;1033" {
        out.push(format!(
            "summary Template is {:?}, not x64;1033",
            s.template
        ));
    }
    if s.word_count & 0x8 != 0 {
        out.push("summary Word Count has 0x8 (elevation not required) set".into());
    }
    if s.word_count & 0x2 == 0 {
        out.push("summary Word Count: the files are not compressed".into());
    }
    if s.security != 2 {
        out.push(format!("summary Security is {}, not 2", s.security));
    }
    if !is_guid(&s.package_code) {
        out.push(format!(
            "summary package code {:?} is not a GUID",
            s.package_code
        ));
    }
    if s.page_count < 500 {
        out.push(format!(
            "summary Page Count (installer version) {} below 500",
            s.page_count
        ));
    }
    out
}

/// SG2-29: the exact table set; forbidden tables named as such.
pub fn tables(p: &Package) -> Vec<String> {
    let mut out = Vec::new();
    for name in p.tables.keys() {
        let lower = name.to_ascii_lowercase();
        if FORBIDDEN_TABLES.contains(&name.as_str())
            || lower.starts_with("odbc")
            || lower.starts_with("wix")
        {
            out.push(format!("forbidden table {name}"));
        } else if !EXPECTED_TABLES.contains(&name.as_str()) {
            out.push(format!("unexpected table {name}"));
        }
    }
    for name in EXPECTED_TABLES {
        if !p.tables.contains_key(name) {
            out.push(format!("missing table {name}"));
        }
    }
    out
}

/// SG2-18: Property table.
pub fn properties(p: &Package) -> Vec<String> {
    let mut out = Vec::new();
    exact_set(
        &mut out,
        "Property",
        &set_of(p, "Property", "Property"),
        &names(&[
            "ALLUSERS",
            "ARPNOMODIFY",
            "ARPPRODUCTICON",
            "ARPNOREPAIR",
            "DefaultUIFont",
            "ErrorDialog",
            "Manufacturer",
            "ProductCode",
            "ProductLanguage",
            "ProductName",
            "ProductVersion",
            "SecureCustomProperties",
            "UpgradeCode",
        ]),
    );
    for (name, want) in [
        ("ALLUSERS", "1"),
        ("ARPPRODUCTICON", ICON),
        ("DefaultUIFont", UI_FONT),
        ("ErrorDialog", ERROR_DIALOG),
        (
            "SecureCustomProperties",
            "WIX_DOWNGRADE_DETECTED;WIX_UPGRADE_DETECTED",
        ),
    ] {
        let got = p.property(name).unwrap_or_default();
        if got != want {
            out.push(format!("property {name} is {got:?}, not {want:?}"));
        }
    }
    out
}

/// SG2-19: features and their components.
pub fn features(p: &Package) -> Vec<String> {
    let mut out = Vec::new();
    exact_set(
        &mut out,
        "Feature",
        &set_of(p, "Feature", "Feature"),
        &names(&["Core", "FrameTiming", "Broker"]),
    );
    for row in p.rows("Feature") {
        let id = p.cell("Feature", row, "Feature");
        let attributes = p.int("Feature", row, "Attributes").unwrap_or(-1);
        let level = p.int("Feature", row, "Level").unwrap_or(-1);
        if !p.cell("Feature", row, "Feature_Parent").is_empty() {
            out.push(format!("feature {id} has a parent"));
        }
        if attributes & 0x8 == 0 {
            out.push(format!("feature {id} can be advertised"));
        }
        let ok = match id.as_str() {
            // DisallowAdvertise (8) and UIDisallowAbsent (16).
            "Core" => attributes == 0x18 && level == 1,
            "FrameTiming" => level == 1,
            "Broker" => level > 1,
            _ => true,
        };
        if !ok {
            out.push(format!(
                "feature {id}: attributes {attributes}, level {level}"
            ));
        }
    }
    let mut got = BTreeSet::new();
    for row in p.rows("FeatureComponents") {
        got.insert(format!(
            "{}/{}",
            p.cell("FeatureComponents", row, "Feature_"),
            p.cell("FeatureComponents", row, "Component_")
        ));
    }
    exact_set(
        &mut out,
        "FeatureComponents",
        &got,
        &names(&[
            "Core/Agent",
            "Core/Collector",
            "Core/StartMenu",
            "Core/Ui",
            "FrameTiming/FrameTimingMarker",
            "FrameTiming/PresentMon",
            "FrameTiming/PresentMonLicence",
            "Broker/Broker",
            // M9.12: the pinned PawnIO modules and their licence text.
            "Broker/PawnioLpcIo",
            "Broker/PawnioAmdFamily17",
            "Broker/PawnioSmbusPiix4",
            "Broker/PawnioCopying",
        ]),
    );
    out
}

/// SG2-20, SG2-21: custom actions, their single DLL source and its hash.
pub fn custom_actions(p: &Package, dll_sha256: &str) -> Vec<String> {
    let mut out = Vec::new();
    exact_set(
        &mut out,
        "CustomAction",
        &set_of(p, "CustomAction", "Action"),
        &ACTIONS.iter().map(|a| a.name.to_owned()).collect(),
    );
    for row in p.rows("CustomAction") {
        let name = p.cell("CustomAction", row, "Action");
        let kind = p.int("CustomAction", row, "Type").unwrap_or(-1);
        if ![SET_PROPERTY, DEFERRED, ROLLBACK, COMMIT, ERROR_ACTION].contains(&kind) {
            out.push(format!(
                "custom action {name} has the forbidden type {kind}"
            ));
        }
        if !p.cell("CustomAction", row, "ExtendedType").is_empty() {
            out.push(format!("custom action {name} has an extended type"));
        }
        if let Some(a) = ACTIONS.iter().find(|a| a.name == name) {
            let source = p.cell("CustomAction", row, "Source");
            let target = p.cell("CustomAction", row, "Target");
            if kind != a.kind || source != a.source || target != a.target {
                out.push(format!(
                    "custom action {name} is ({kind}, {source}, {target:?}), not ({}, {}, {:?})",
                    a.kind, a.source, a.target
                ));
            }
        }
    }
    exact_set(
        &mut out,
        "Binary",
        &set_of(p, "Binary", "Name"),
        &names(&["PerfySetup"]),
    );
    if let Some(row) = p.find("Binary", "Name", "PerfySetup") {
        match row.get(1) {
            Some(Field::Stream(bytes)) => {
                let got: String = perfy_win::sha256::sha256(bytes)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                if !got.eq_ignore_ascii_case(dll_sha256) {
                    out.push(format!(
                        "Binary PerfySetup has SHA-256 {got}, the audited perfy_setup.dll {dll_sha256}"
                    ));
                }
            }
            _ => out.push("Binary PerfySetup holds no stream".into()),
        }
    }
    out
}

/// M5.9: the Icon table holds exactly the application icon, whose stream is the committed `perfy.ico`
/// (`icon_sha256`, hexadecimal).
pub fn icon(p: &Package, icon_sha256: &str) -> Vec<String> {
    let mut out = Vec::new();
    exact_set(
        &mut out,
        "Icon",
        &set_of(p, "Icon", "Name"),
        &names(&[ICON]),
    );
    if let Some(row) = p.find("Icon", "Name", ICON) {
        match row.get(1) {
            Some(Field::Stream(bytes)) => {
                let got: String = perfy_win::sha256::sha256(bytes)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                if !got.eq_ignore_ascii_case(icon_sha256) {
                    out.push(format!(
                        "Icon {ICON} has SHA-256 {got}, the committed assets/icon/perfy.ico {icon_sha256}"
                    ));
                }
            }
            _ => out.push(format!("Icon {ICON} holds no stream")),
        }
    }
    out
}

fn sequence(p: &Package, table: &str, action: &str) -> Option<i32> {
    p.find(table, "Action", action)
        .and_then(|r| p.int(table, r, "Sequence"))
}

/// SG2-22 to SG2-24: where and when the custom actions run.
pub fn sequences(p: &Package) -> Vec<String> {
    let mut out = Vec::new();
    let custom: BTreeSet<String> = set_of(p, "CustomAction", "Action");
    for table in [
        "InstallUISequence",
        "AdminExecuteSequence",
        "AdminUISequence",
        "AdvtExecuteSequence",
    ] {
        for action in set_of(p, table, "Action") {
            if custom.contains(&action) {
                out.push(format!("custom action {action} is sequenced in {table}"));
            }
        }
    }
    let ies = "InstallExecuteSequence";
    for a in &ACTIONS {
        match p.find(ies, "Action", a.name) {
            None => out.push(format!("{} is not in {ies}", a.name)),
            Some(row) => {
                let got = p.cell(ies, row, "Condition");
                let want = condition_of(a.name);
                if got != want {
                    out.push(format!("{} runs on {got:?}, not on {want:?}", a.name));
                }
            }
        }
    }
    let at = |a: &str| sequence(p, ies, a).unwrap_or(-1);
    for (twin, action) in TWINS {
        if at(twin) < 0 || at(twin) + 1 != at(action) {
            out.push(format!(
                "rollback {twin} ({}) does not come right before {action} ({})",
                at(twin),
                at(action)
            ));
        }
    }
    let mut between = |name: &str, low: &str, high: &str| {
        if !(at(low) < at(name) && at(name) < at(high)) {
            out.push(format!(
                "{name} ({}) is not between {low} ({}) and {high} ({})",
                at(name),
                at(low),
                at(high)
            ));
        }
    };
    for name in [
        "SetPerfyConfigure",
        "SetPerfyCommitKeep",
        "PerfyConfigureRollback",
        "PerfyConfigure",
        "PerfyFrameTimingOnRollback",
        "PerfyFrameTimingOn",
        "PerfyFrameTimingOffRollback",
        "PerfyFrameTimingOff",
        "SetPerfyBrokerOn",
        "PerfyBrokerOnRollback",
        "PerfyBrokerOn",
        "PerfyBrokerOffRollback",
        "PerfyBrokerOff",
    ] {
        between(name, "MsiConfigureServices", "StartServices");
    }
    for name in [
        "SetPerfyPurge",
        "SetPerfyCommitRemove",
        "PerfyUnconfigureRollback",
        "PerfyUnconfigure",
    ] {
        between(name, "StopServices", "DeleteServices");
    }
    for name in ["PerfyPurge", "PerfyCommit"] {
        between(name, "StartServices", "InstallFinalize");
    }
    // C1-F03: after the feature action states are known, before anything is validated or changed.
    between("PerfyRefuseCoreRemoval", "CostFinalize", "InstallValidate");
    between(
        "PerfyRefuseUnreconfiguredChange",
        "CostFinalize",
        "InstallValidate",
    );
    for (setter, action) in [
        ("SetPerfyConfigure", "PerfyConfigure"),
        ("SetPerfyBrokerOn", "PerfyBrokerOn"),
        ("SetPerfyPurge", "PerfyPurge"),
        ("SetPerfyCommitRemove", "PerfyCommit"),
        ("SetPerfyCommitKeep", "PerfyCommit"),
    ] {
        if at(setter) >= at(action) {
            out.push(format!("{setter} does not come before {action}"));
        }
    }
    // C1-F02: the standard actions that enforce the launch conditions, the downgrade refusal and the major
    // upgrade must run in a `/qn` install too (InstallUISequence does not run then), unconditionally and
    // before InstallValidate.
    for name in [
        "FindRelatedProducts",
        "LaunchConditions",
        "MigrateFeatureStates",
    ] {
        match p.find(ies, "Action", name) {
            None => out.push(format!("{name} is not in {ies}")),
            Some(row) => {
                if !p.cell(ies, row, "Condition").is_empty() {
                    out.push(format!("{name} has a condition in {ies}"));
                }
                if at(name) >= at("InstallValidate") {
                    out.push(format!(
                        "{name} ({}) does not come before InstallValidate ({}) in {ies}",
                        at(name),
                        at("InstallValidate")
                    ));
                }
            }
        }
    }
    if at("RemoveExistingProducts") != at("InstallInitialize") + 1 {
        out.push("RemoveExistingProducts is not scheduled right after InstallInitialize".into());
    }
    out
}

/// SG2-25 to SG2-27: services, their configuration and their permissions.
pub fn services(p: &Package) -> Vec<String> {
    let mut out = Vec::new();
    let t = "ServiceInstall";
    exact_set(
        &mut out,
        t,
        &set_of(p, t, "ServiceInstall"),
        &names(&["PerfyService", "PerfyBrokerService"]),
    );
    for (id, name, start, account, component) in [
        ("PerfyService", "Perfy", 2, r"NT SERVICE\Perfy", "Collector"),
        (
            "PerfyBrokerService",
            "PerfyBroker",
            2,
            "LocalSystem",
            "Broker",
        ),
    ] {
        let Some(row) = p.find(t, "ServiceInstall", id) else {
            continue;
        };
        let got = format!(
            "{} type {:?} start {:?} error {:?} account {:?} password {:?} arguments {:?} component {} group {:?}",
            p.cell(t, row, "Name"),
            p.int(t, row, "ServiceType"),
            p.int(t, row, "StartType"),
            p.int(t, row, "ErrorControl"),
            p.cell(t, row, "StartName"),
            p.cell(t, row, "Password"),
            p.cell(t, row, "Arguments"),
            p.cell(t, row, "Component_"),
            p.cell(t, row, "LoadOrderGroup") + &p.cell(t, row, "Dependencies"),
        );
        // Own process (0x10), normal error control with the Vital flag (0x8001), no password (virtual account
        // and LocalSystem), DEC-82 argument.
        let want = format!(
            "{name} type Some(16) start Some({start}) error Some(32769) account {account:?} password \"\" arguments \"--service\" component {component} group \"\""
        );
        if got != want {
            out.push(format!("ServiceInstall {id} is {got}, not {want}"));
        }
    }
    if let Some(c) = p.find("Component", "Component", "Collector") {
        let key = p.cell("Component", c, "KeyPath");
        let file = p
            .find("File", "File", &key)
            .map(|f| long_name(&p.cell("File", f, "FileName")));
        if file.as_deref() != Some("perfy-collector.exe") {
            out.push(format!(
                "the Perfy service component's KeyPath is {key} ({file:?})"
            ));
        }
    }
    let t = "ServiceControl";
    let mut got = BTreeSet::new();
    for row in p.rows(t) {
        got.insert(format!(
            "{} {} {} {} {}",
            p.cell(t, row, "Name"),
            p.cell(t, row, "Event"),
            p.cell(t, row, "Wait"),
            p.cell(t, row, "Component_"),
            p.cell(t, row, "Arguments")
        ));
    }
    // Both services: start on install, stop on install and uninstall, delete on uninstall (0xA3), with Wait.
    exact_set(
        &mut out,
        t,
        &got,
        &names(&["Perfy 163 1 Collector ", "PerfyBroker 163 1 Broker "]),
    );
    let t = "MsiServiceConfig";
    let mut got = BTreeSet::new();
    for row in p.rows(t) {
        got.insert(format!(
            "{} {} {} {} {}",
            p.cell(t, row, "Name"),
            p.cell(t, row, "Event"),
            p.cell(t, row, "ConfigType"),
            p.cell(t, row, "Argument"),
            p.cell(t, row, "Component_")
        ));
    }
    let mut want = BTreeSet::new();
    for (service, component) in [("Perfy", "Collector"), ("PerfyBroker", "Broker")] {
        // Event 5 = install and reinstall. 4: failure-actions flag; 5: SID type unrestricted; 6: required
        // privileges; 7: preshutdown timeout in ms.
        for (kind, arg) in [
            (4, "1"),
            (5, "1"),
            (6, plan::REQUIRED_PRIVILEGES[0]),
            (7, "10000"),
        ] {
            want.insert(format!("{service} 5 {kind} {arg} {component}"));
        }
    }
    exact_set(&mut out, t, &got, &want);
    let t = "MsiLockPermissionsEx";
    let mut got = BTreeSet::new();
    for row in p.rows(t) {
        let sddl = p.cell(t, row, "SDDLText");
        if ["[", "%", "<", ";SY)", ";BA)", ";IU)", ";SU)"]
            .iter()
            .any(|bad| sddl.contains(bad))
        {
            out.push(format!(
                "MsiLockPermissionsEx SDDL {sddl:?} is not literal SIDs only"
            ));
        }
        got.insert(format!(
            "{} {} {} {}",
            p.cell(t, row, "LockObject"),
            p.cell(t, row, "Table"),
            sddl,
            p.cell(t, row, "Condition")
        ));
    }
    exact_set(
        &mut out,
        t,
        &got,
        &names(&[
            &format!("PerfyService ServiceInstall {} ", plan::SERVICE_SDDL),
            &format!("PerfyBrokerService ServiceInstall {} ", plan::SERVICE_SDDL),
        ]),
    );
    out
}

/// SG2-28: registry rows: HKLM only (HKMU for the shortcut's KeyPath, HKLM in a per-machine package), fixed
/// values, exactly one Run value, no property references.
pub fn registry(p: &Package) -> Vec<String> {
    let mut out = Vec::new();
    let t = "Registry";
    let mut got = BTreeSet::new();
    for row in p.rows(t) {
        let root = p.int(t, row, "Root").unwrap_or(99);
        let key = p.cell(t, row, "Key");
        let name = p.cell(t, row, "Name");
        let value = p.cell(t, row, "Value");
        let all = format!("{key} {name} {value}");
        for bad in [
            "READER_SID",
            "RMSDK_DIR",
            "PAWNIO_DIR",
            "PERFY_",
            "RunOnce",
            "[",
        ] {
            if all.contains(bad) {
                out.push(format!("Registry row {key}\\{name} contains {bad}"));
            }
        }
        got.insert(format!(
            "{root} {key} | {name} | {value} | {}",
            p.cell(t, row, "Component_")
        ));
    }
    let event = r"SYSTEM\CurrentControlSet\Services\EventLog\Application\Perfy";
    let broker_event = r"SYSTEM\CurrentControlSet\Services\EventLog\Application\PerfyBroker";
    exact_set(
        &mut out,
        t,
        &got,
        &names(&[
            &format!("2 {event} | - |  | Collector"),
            &format!(
                "2 {event} | EventMessageFile | C:\\Program Files\\Perfy\\perfy-collector.exe | Collector"
            ),
            &format!("2 {event} | TypesSupported | #7 | Collector"),
            // The broker's event source (host.rs EVENT_SOURCE), removed with the Broker component.
            &format!("2 {broker_event} | - |  | Broker"),
            &format!(
                "2 {broker_event} | EventMessageFile | C:\\Program Files\\Perfy\\perfy-broker.exe | Broker"
            ),
            &format!("2 {broker_event} | TypesSupported | #7 | Broker"),
            "2 Software\\Microsoft\\Windows\\CurrentVersion\\Run | Perfy | \"C:\\Program Files\\Perfy\\perfy-agent.exe\" --supervise | Agent",
            "-1 Software\\Perfy | StartMenuShortcut | #1 | StartMenu",
            // C1-F04: the FrameTiming feature's one component until PresentMon (M8).
            "2 Software\\Perfy | FrameTiming | #1 | FrameTimingMarker",
        ]),
    );
    out
}

/// SG2-14, SG2-28, SG2-30: directories, files, the shortcut, launch conditions and the upgrade table; nothing
/// under ProgramData.
pub fn layout(p: &Package) -> Vec<String> {
    let mut out = Vec::new();
    let mut dirs = BTreeSet::new();
    for row in p.rows("Directory") {
        dirs.insert(format!(
            "{} < {} = {}",
            p.cell("Directory", row, "Directory"),
            p.cell("Directory", row, "Directory_Parent"),
            p.cell("Directory", row, "DefaultDir")
        ));
    }
    exact_set(
        &mut out,
        "Directory",
        &dirs,
        &names(&[
            "TARGETDIR <  = SourceDir",
            "ProgramFiles64Folder < TARGETDIR = PFiles64",
            "INSTALLFOLDER < ProgramFiles64Folder = Perfy",
            "PAWNIOFOLDER < INSTALLFOLDER = pawnio",
            "ProgramMenuFolder < TARGETDIR = PMenu",
        ]),
    );
    let mut files = BTreeSet::new();
    for row in p.rows("File") {
        files.insert(format!(
            "{} {} {}",
            p.cell("File", row, "File"),
            p.cell("File", row, "Component_"),
            long_name(&p.cell("File", row, "FileName"))
        ));
    }
    exact_set(
        &mut out,
        "File",
        &files,
        &names(&[
            "PerfyCollectorExe Collector perfy-collector.exe",
            "PerfyAgentExe Agent perfy-agent.exe",
            "PerfyExe Ui perfy.exe",
            "PerfyBrokerExe Broker perfy-broker.exe",
            // M8: the bundled PresentMon (pinned SHA-256, checked on the payload) and its MIT licence text.
            "PresentMonExe PresentMon PresentMon-2.5.1-x64.exe",
            "PresentMonLicence PresentMonLicence PresentMon-LICENSE.txt",
            // M9.12: the pinned PawnIO modules (SHA-256 checked on the payload) and the release's LGPL text.
            "PawnioLpcIoBin PawnioLpcIo LpcIO.bin",
            "PawnioAmdFamily17Bin PawnioAmdFamily17 AMDFamily17.bin",
            "PawnioSmbusPiix4Bin PawnioSmbusPiix4 SmbusPIIX4.bin",
            "PawnioCopying PawnioCopying COPYING",
        ]),
    );
    let t = "Shortcut";
    let mut shortcuts = BTreeSet::new();
    for row in p.rows(t) {
        shortcuts.insert(format!(
            "{} {} {} [{}] [{}] {}",
            p.cell(t, row, "Directory_"),
            p.cell(t, row, "Component_"),
            p.cell(t, row, "Target"),
            p.cell(t, row, "Arguments"),
            p.cell(t, row, "WkDir"),
            p.cell(t, row, "Icon_")
        ));
    }
    exact_set(
        &mut out,
        t,
        &shortcuts,
        &names(&["ProgramMenuFolder StartMenu [#PerfyExe] [] [] perfy.ico"]),
    );
    if let Err(e) = embedded_cabinets(p) {
        out.push(e);
    }
    let conditions = set_of(p, "LaunchCondition", "Condition");
    for needed in [
        "Privileged",
        "NOT RollbackDisabled",
        "NOT WIX_DOWNGRADE_DETECTED",
    ] {
        if !conditions.contains(needed) {
            out.push(format!("LaunchCondition {needed} is missing"));
        }
    }
    exact_set(
        &mut out,
        "LaunchCondition",
        &conditions,
        &names(&[
            "Privileged",
            "NOT RollbackDisabled",
            "NOT WIX_DOWNGRADE_DETECTED",
            OS_CONDITION,
            VC_CONDITION,
        ]),
    );
    let upgrade_code = p.property("UpgradeCode").unwrap_or_default();
    let version = p.property("ProductVersion").unwrap_or_default();
    let mask = |v: String| {
        if v == version {
            "<version>".to_owned()
        } else {
            v
        }
    };
    let mut upgrades = BTreeSet::new();
    for row in p.rows("Upgrade") {
        upgrades.insert(format!(
            "{} {} {} {} {}",
            p.cell("Upgrade", row, "UpgradeCode") == upgrade_code,
            mask(p.cell("Upgrade", row, "VersionMin")),
            mask(p.cell("Upgrade", row, "VersionMax")),
            p.cell("Upgrade", row, "Attributes"),
            p.cell("Upgrade", row, "ActionProperty")
        ));
    }
    // 513: VersionMaxInclusive (0x200) + MigrateFeatures (0x1); 2: OnlyDetect (downgrade).
    exact_set(
        &mut out,
        "Upgrade",
        &upgrades,
        &names(&[
            "true  <version> 513 WIX_UPGRADE_DETECTED",
            "true <version>  2 WIX_DOWNGRADE_DETECTED",
        ]),
    );
    out
}

/// SG2-31: no formatted text resolves user-influenced data while acting as SYSTEM. Every string cell of every
/// table but `_Validation` (whose descriptions are not formatted) is scanned.
pub fn formatted(p: &Package) -> Vec<String> {
    let mut out = Vec::new();
    for (name, table) in &p.tables {
        if name == "_Validation" {
            continue;
        }
        for row in &table.rows {
            for (column, field) in table.columns.iter().zip(row) {
                let Field::Str(text) = field else { continue };
                let lower = text.to_ascii_lowercase();
                for bad in FORBIDDEN_TEXT {
                    if lower.contains(bad) {
                        out.push(format!("{name}.{column} {text:?} contains {bad}"));
                    }
                }
            }
        }
    }
    out
}

/// SG3b-10, M9.12: the installer properties `RMSDK_DIR` and `PAWNIO_DIR` (compared without case) appear in no
/// table but as the CustomActionData setter of `PerfyBrokerOn`, whose action accepts only the pinned folders. A
/// Registry row, another setter, a Property default, a condition or a secure property naming one would bypass that
/// validation or let a value reach a table that a repair re-applies.
pub fn rmsdk_property(p: &Package) -> Vec<String> {
    let mut out = Vec::new();
    for (name, table) in &p.tables {
        if name == "_Validation" {
            continue;
        }
        for row in &table.rows {
            for (column, field) in table.columns.iter().zip(row) {
                let Field::Str(text) = field else { continue };
                let upper = text.to_ascii_uppercase();
                let Some(property) = VALIDATED_PROPERTIES.iter().find(|p| upper.contains(*p))
                else {
                    continue;
                };
                let setter = name == "CustomAction"
                    && column == "Target"
                    && row.first() == Some(&Field::Str("SetPerfyBrokerOn".into()))
                    && text == RMSDK_SETTER;
                if !setter {
                    out.push(format!(
                        "{name}.{column} {text:?} names {property} outside the validated setter SetPerfyBrokerOn"
                    ));
                }
            }
        }
    }
    out
}

/// The VC runtime prerequisite (DEC-86) as `cargo xtask msi` pins it: the minimum version for the message and
/// the Signature table's MinVersion (just below it, because the engine compares MinVersion exclusively).
pub struct VcRuntime {
    pub min: String,
    pub search: String,
}

/// The Windows 11 condition: Windows Installer reports VersionNT 603 on Windows 10 and 11, so the build comes from
/// a registry search ([`OS_PROPERTY`]); a missing or non-numeric value fails it.
pub const OS_PROPERTY: &str = "PERFY_OS_BUILD";
pub const OS_CONDITION: &str = "VersionNT64 AND PERFY_OS_BUILD >= 22000";
pub const OS_MESSAGE: &str = "Perfy needs 64-bit Windows 11 (build 22000 or later).";

/// The property the search sets and the launch condition that needs it; never blocks maintenance or removal.
pub const VC_PROPERTY: &str = "PERFY_VCRUNTIME140";
pub const VC_CONDITION: &str = "Installed OR PERFY_VCRUNTIME140";

/// SG2-F43 (DEC-86): exactly these read-only searches: `vcruntime140.dll` of at least the pinned version in
/// `[System64Folder]` (no subfolder), setting only [`VC_PROPERTY`]; the Windows build (M5.242:
/// `CurrentBuildNumber` under `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion`, raw value, 64-bit view),
/// setting only [`OS_PROPERTY`]; and (DEC-79, DEC-114) `Platform.dll` and `Device.dll` in the pinned SDK folder
/// `plan::RMSDK_DIR` (literal path, no subfolder), setting only [`SDK_PROPERTIES`]. AppSearch in both sequences
/// before LaunchConditions, unconditional; the VC launch condition starts with `Installed OR` and names the
/// version; the Windows 11 condition says so.
pub fn prerequisite(p: &Package, vc: &VcRuntime) -> Vec<String> {
    let mut out = Vec::new();
    let rows = |table: &str, columns: &[&str]| -> BTreeSet<String> {
        p.rows(table)
            .iter()
            .map(|r| {
                columns
                    .iter()
                    .map(|c| p.cell(table, r, c))
                    .collect::<Vec<_>>()
                    .join(" | ")
            })
            .collect()
    };
    let got = rows("AppSearch", &["Property", "Signature_"]);
    exact_set(
        &mut out,
        "AppSearch",
        &got,
        &names(&[
            &format!("{VC_PROPERTY} | PerfyVcRuntimeFile"),
            &format!("{OS_PROPERTY} | PerfyOsBuildSearch"),
            &format!("{} | PerfyRmsdkPlatformFile", SDK_PROPERTIES[0]),
            &format!("{} | PerfyRmsdkDeviceFile", SDK_PROPERTIES[1]),
        ]),
    );
    // Root 2: HKLM; Type 18: a raw value (2) in the 64-bit view (16).
    let got = rows("RegLocator", &["Signature_", "Root", "Key", "Name", "Type"]);
    exact_set(
        &mut out,
        "RegLocator",
        &got,
        &names(&[
            r"PerfyOsBuildSearch | 2 | SOFTWARE\Microsoft\Windows NT\CurrentVersion | CurrentBuildNumber | 18",
        ]),
    );
    match p.find("LaunchCondition", "Condition", OS_CONDITION) {
        None => out.push(format!("LaunchCondition {OS_CONDITION} is missing")),
        Some(row) => {
            let got = p.cell("LaunchCondition", row, "Description");
            if got != OS_MESSAGE {
                out.push(format!(
                    "LaunchCondition {OS_CONDITION} says {got:?}, not {OS_MESSAGE:?}"
                ));
            }
        }
    }
    let got = rows(
        "Signature",
        &[
            "Signature",
            "FileName",
            "MinVersion",
            "MaxVersion",
            "MinSize",
            "MaxSize",
            "MinDate",
            "MaxDate",
            "Languages",
        ],
    );
    exact_set(
        &mut out,
        "Signature",
        &got,
        &names(&[
            &format!(
                "PerfyVcRuntimeFile | vcruntime140.dll | {} |  |  |  |  |  | ",
                vc.search
            ),
            "PerfyRmsdkPlatformFile | Platform.dll |  |  |  |  |  |  | ",
            "PerfyRmsdkDeviceFile | Device.dll |  |  |  |  |  |  | ",
        ]),
    );
    let got = rows("DrLocator", &["Signature_", "Parent", "Path", "Depth"]);
    exact_set(
        &mut out,
        "DrLocator",
        &got,
        &names(&[
            "PerfySystem64Search |  | [System64Folder] | 0",
            "PerfyVcRuntimeFile | PerfySystem64Search |  | ",
            &format!("PerfyRmsdkPlatformDir |  | {} | 0", plan::RMSDK_DIR),
            "PerfyRmsdkPlatformFile | PerfyRmsdkPlatformDir |  | ",
            &format!("PerfyRmsdkDeviceDir |  | {} | 0", plan::RMSDK_DIR),
            "PerfyRmsdkDeviceFile | PerfyRmsdkDeviceDir |  | ",
        ]),
    );
    for table in ["InstallUISequence", "InstallExecuteSequence"] {
        let search = p.find(table, "Action", "AppSearch");
        let launch = sequence(p, table, "LaunchConditions");
        match search {
            None => out.push(format!("AppSearch is not in {table}")),
            Some(row) => {
                let at = p.int(table, row, "Sequence").unwrap_or(-1);
                if !p.cell(table, row, "Condition").is_empty() {
                    out.push(format!("AppSearch has a condition in {table}"));
                }
                if launch.is_none_or(|l| at < 0 || at >= l) {
                    out.push(format!(
                        "AppSearch ({at}) does not come before LaunchConditions ({launch:?}) in {table}"
                    ));
                }
            }
        }
    }
    let message = format!(
        "Perfy needs the Microsoft Visual C++ 2015-2022 runtime (x64), version {} or newer.",
        vc.min
    );
    match p.find("LaunchCondition", "Condition", VC_CONDITION) {
        None => out.push(format!("LaunchCondition {VC_CONDITION} is missing")),
        Some(row) => {
            let got = p.cell("LaunchCondition", row, "Description");
            if got != message {
                out.push(format!(
                    "LaunchCondition {VC_CONDITION} says {got:?}, not {message:?}"
                ));
            }
        }
    }
    for row in p.rows("LaunchCondition") {
        let c = p.cell("LaunchCondition", row, "Condition");
        if c.contains(VC_PROPERTY) && !c.starts_with("Installed OR ") {
            out.push(format!(
                "LaunchCondition {c:?} on the prerequisite does not start with Installed OR"
            ));
        }
    }
    out
}

/// DEC-79 / DEC-114: the properties of the SDK detection. They only choose the dialog's texts: AppSearch and
/// ControlCondition are the only tables that may name them.
pub const SDK_PROPERTIES: [&str; 2] = ["PERFY_RMSDK_PLATFORM", "PERFY_RMSDK_DEVICE"];
/// The detection's result as the dialog's conditions write it.
pub const SDK_FOUND: &str = "PERFY_RMSDK_PLATFORM AND PERFY_RMSDK_DEVICE";
/// AMD's download page of the Ryzen Master Monitoring SDK (README), the one web address the package may name.
pub const SDK_PAGE: &str = "https://www.amd.com/en/developer/ryzen-master-monitoring-sdk.html";
/// The dialog that shows the SDK state and the link, and its one Hyperlink control.
pub const SDK_DIALOG: &str = "PerfySdkDlg";
pub const SDK_LINK_CONTROL: &str = "Download";
/// The control that shows the address as plain text (it opens nothing).
pub const SDK_ADDRESS_CONTROL: &str = "DownloadAddress";
/// The default text style (`DefaultUIFont`) and the engine's message dialog (`ErrorDialog`).
pub const UI_FONT: &str = "PerfyFont";
pub const ERROR_DIALOG: &str = "PerfyErrorDlg";
/// Every dialog of the package.
pub const DIALOGS: [&str; 7] = [
    SDK_DIALOG,
    "PerfyProgressDlg",
    "PerfyExitDlg",
    "PerfyUserExitDlg",
    "PerfyFatalErrorDlg",
    ERROR_DIALOG,
    "FilesInUse",
];
/// The control types the dialogs may use: no edit field, check box, radio group, combo box, selection tree or
/// folder browser, so that no control can set a property or a feature state.
pub const CONTROL_TYPES: [&str; 6] = [
    "Text",
    "PushButton",
    "Line",
    "ProgressBar",
    "ListBox",
    "Hyperlink",
];

/// The Hyperlink control's text: the fixed address, literal (no property, so no run can change it).
pub fn sdk_link() -> String {
    format!(
        r#"<a href="{SDK_PAGE}">Download page: open AMD's Ryzen Master Monitoring SDK page in your browser</a>"#
    )
}

/// The ControlCondition table: which SDK text shows; the link only when the SDK is missing and the
/// user-interface process is not elevated (MsiRunningElevated). Install (DEC-114, DEC-115) is enabled when the
/// command line gives READER_SID (a staged step) or for an upgrade of an installed Perfy (`WIX_UPGRADE_DETECTED`),
/// opened from any folder (architecture.md §7.5: the cached package is complete and no custom action runs on
/// repair); a double-clicked first install only shows the SDK state (it needs READER_SID). One of the texts
/// NoReader (first install) and UpgradeHere shows when READER_SID is not given.
pub fn control_conditions() -> BTreeSet<String> {
    let missing = format!("NOT ({SDK_FOUND})");
    let upgrade = "WIX_UPGRADE_DETECTED";
    let install = format!("READER_SID OR {upgrade}");
    [
        ("SdkFound", "Show", SDK_FOUND.to_owned()),
        ("SdkFound", "Hide", missing.clone()),
        ("SdkMissing", "Show", missing.clone()),
        ("SdkMissing", "Hide", SDK_FOUND.to_owned()),
        (
            SDK_LINK_CONTROL,
            "Show",
            format!("{missing} AND NOT MsiRunningElevated"),
        ),
        (
            SDK_LINK_CONTROL,
            "Hide",
            format!("({SDK_FOUND}) OR MsiRunningElevated"),
        ),
        (SDK_ADDRESS_CONTROL, "Show", missing),
        (SDK_ADDRESS_CONTROL, "Hide", SDK_FOUND.to_owned()),
        (
            "NoReader",
            "Show",
            format!("NOT READER_SID AND NOT {upgrade}"),
        ),
        ("NoReader", "Hide", format!("READER_SID OR {upgrade}")),
        (
            "UpgradeHere",
            "Show",
            format!("NOT READER_SID AND {upgrade}"),
        ),
        (
            "UpgradeHere",
            "Hide",
            format!("READER_SID OR NOT {upgrade}"),
        ),
        ("Install", "Enable", install.clone()),
        ("Install", "Disable", format!("NOT ({install})")),
    ]
    .into_iter()
    .map(|(control, action, condition)| {
        format!("{SDK_DIALOG} | {control} | {action} | {condition}")
    })
    .collect()
}

/// The ControlEvent table: every event ends a dialog (no DoAction, no property or feature-state event, no other
/// dialog), with the argument the engine expects.
pub const CONTROL_EVENTS: [&str; 16] = [
    "PerfySdkDlg | Install | EndDialog | Return | 1",
    "PerfySdkDlg | Cancel | EndDialog | Exit | 1",
    "PerfyProgressDlg | Cancel | EndDialog | Exit | 1",
    "PerfyExitDlg | Finish | EndDialog | Return | 1",
    "PerfyUserExitDlg | Finish | EndDialog | Exit | 1",
    "PerfyFatalErrorDlg | Finish | EndDialog | Exit | 1",
    "PerfyErrorDlg | A | EndDialog | ErrorAbort | 1",
    "PerfyErrorDlg | C | EndDialog | ErrorCancel | 1",
    "PerfyErrorDlg | I | EndDialog | ErrorIgnore | 1",
    "PerfyErrorDlg | N | EndDialog | ErrorNo | 1",
    "PerfyErrorDlg | O | EndDialog | ErrorOk | 1",
    "PerfyErrorDlg | R | EndDialog | ErrorRetry | 1",
    "PerfyErrorDlg | Y | EndDialog | ErrorYes | 1",
    "FilesInUse | Retry | EndDialog | Retry | 1",
    "FilesInUse | Ignore | EndDialog | Ignore | 1",
    "FilesInUse | Exit | EndDialog | Exit | 1",
];

/// Where the dialogs are sequenced: the SDK dialog only in a full-UI first install or major upgrade, the progress
/// dialog before ExecuteAction, the exit dialogs on success (-1), cancel (-2) and error (-3); the same without the
/// SDK dialog in AdminUISequence; no dialog in an execute sequence.
pub const DIALOG_SEQUENCES: [&str; 9] = [
    "InstallUISequence | PerfySdkDlg | NOT Installed | 1298",
    "InstallUISequence | PerfyProgressDlg |  | 1299",
    "InstallUISequence | PerfyExitDlg |  | -1",
    "InstallUISequence | PerfyUserExitDlg |  | -2",
    "InstallUISequence | PerfyFatalErrorDlg |  | -3",
    "AdminUISequence | PerfyProgressDlg |  | 1299",
    "AdminUISequence | PerfyExitDlg |  | -1",
    "AdminUISequence | PerfyUserExitDlg |  | -2",
    "AdminUISequence | PerfyFatalErrorDlg |  | -3",
];

/// "Dialog/Control" of a row of `table`.
fn control_of(p: &Package, table: &str, row: &[Field]) -> String {
    format!(
        "{}/{}",
        p.cell(table, row, "Dialog_"),
        p.cell(table, row, "Control_")
    )
}

/// The rows of `table` as `a | b | ...` over `columns`.
fn joined(p: &Package, table: &str, columns: &[&str]) -> BTreeSet<String> {
    p.rows(table)
        .iter()
        .map(|r| {
            columns
                .iter()
                .map(|c| p.cell(table, r, c))
                .collect::<Vec<_>>()
                .join(" | ")
        })
        .collect()
}

/// DEC-79, DEC-114: the setup dialogs show the SDK state and open AMD's page through the one Hyperlink control,
/// and can change nothing. The dialog set is exact; controls are of [`CONTROL_TYPES`] and bind no property but
/// the engine's FileInUseProcess list; the only link is [`sdk_link`] (another web address, `href`, or a property in
/// the link is refused); every control event is an EndDialog of [`CONTROL_EVENTS`]; the control conditions are
/// [`control_conditions`]; the EventMapping rows are the progress dialog's two; the ListBox table is empty; the
/// dialogs are sequenced as [`DIALOG_SEQUENCES`] and in no execute sequence; the detection properties appear
/// only in AppSearch and ControlCondition.
pub fn ui(p: &Package) -> Vec<String> {
    let mut out = Vec::new();
    exact_set(
        &mut out,
        "Dialog",
        &set_of(p, "Dialog", "Dialog"),
        &names(&DIALOGS),
    );
    let t = "Control";
    let mut links = 0;
    for row in p.rows(t) {
        let dialog = p.cell(t, row, "Dialog_");
        let control = p.cell(t, row, "Control");
        let kind = p.cell(t, row, "Type");
        let property = p.cell(t, row, "Property");
        let text = p.cell(t, row, "Text");
        if !CONTROL_TYPES.contains(&kind.as_str()) {
            out.push(format!(
                "control {dialog}/{control} has the forbidden type {kind}"
            ));
        }
        let engine_list =
            dialog == "FilesInUse" && kind == "ListBox" && property == "FileInUseProcess";
        if !property.is_empty() && !engine_list {
            out.push(format!(
                "control {dialog}/{control} binds the property {property}"
            ));
        }
        if kind == "ListBox" && !engine_list {
            out.push(format!(
                "control {dialog}/{control} is a list other than FilesInUse's"
            ));
        }
        let is_link = dialog == SDK_DIALOG && control == SDK_LINK_CONTROL && kind == "Hyperlink";
        if kind == "Hyperlink" {
            links += 1;
            if !is_link {
                out.push(format!("control {dialog}/{control} is another hyperlink"));
            } else if text != sdk_link() {
                out.push(format!(
                    "the download link is {text:?}, not {:?} (a fixed address, no property)",
                    sdk_link()
                ));
            }
        }
        let lower = text.to_ascii_lowercase();
        let address = dialog == SDK_DIALOG && control == SDK_ADDRESS_CONTROL && text == SDK_PAGE;
        let web = lower.contains("://") || lower.contains("href") || lower.contains("<a");
        if web && !is_link && !address {
            out.push(format!(
                "control {dialog}/{control} names a web address or link: {text:?}"
            ));
        }
    }
    if links != 1 {
        out.push(format!(
            "{links} Hyperlink controls, not the one download link"
        ));
    }
    let t = "ControlEvent";
    for row in p.rows(t) {
        let event = p.cell(t, row, "Event");
        if event != "EndDialog" {
            out.push(format!(
                "control event {event} of {} is not EndDialog (it would run an action, set a property or open a dialog)",
                control_of(p, t, row)
            ));
        }
    }
    exact_set(
        &mut out,
        t,
        &joined(
            p,
            t,
            &["Dialog_", "Control_", "Event", "Argument", "Condition"],
        ),
        &names(&CONTROL_EVENTS),
    );
    exact_set(
        &mut out,
        "ControlCondition",
        &joined(
            p,
            "ControlCondition",
            &["Dialog_", "Control_", "Action", "Condition"],
        ),
        &control_conditions(),
    );
    exact_set(
        &mut out,
        "EventMapping",
        &joined(
            p,
            "EventMapping",
            &["Dialog_", "Control_", "Event", "Attribute"],
        ),
        &names(&[
            "PerfyProgressDlg | ActionText | ActionText | Text",
            "PerfyProgressDlg | Progress | SetProgress | Progress",
        ]),
    );
    if !p.rows("ListBox").is_empty() {
        out.push("ListBox: authored rows (the engine fills FileInUseProcess)".into());
    }
    let dialogs = set_of(p, "Dialog", "Dialog");
    let mut sequenced = BTreeSet::new();
    for table in [
        "InstallUISequence",
        "AdminUISequence",
        "InstallExecuteSequence",
        "AdminExecuteSequence",
        "AdvtExecuteSequence",
    ] {
        for row in p.rows(table) {
            let action = p.cell(table, row, "Action");
            if dialogs.contains(&action) || DIALOGS.contains(&action.as_str()) {
                sequenced.insert(format!(
                    "{table} | {action} | {} | {}",
                    p.cell(table, row, "Condition"),
                    p.cell(table, row, "Sequence")
                ));
            }
        }
    }
    exact_set(
        &mut out,
        "dialog sequence",
        &sequenced,
        &names(&DIALOG_SEQUENCES),
    );
    for (name, table) in &p.tables {
        if ["_Validation", "AppSearch", "ControlCondition"].contains(&name.as_str()) {
            continue;
        }
        for row in &table.rows {
            for (column, field) in table.columns.iter().zip(row) {
                let Field::Str(text) = field else { continue };
                let upper = text.to_ascii_uppercase();
                if let Some(property) = SDK_PROPERTIES.iter().find(|p| upper.contains(*p)) {
                    out.push(format!(
                        "{name}.{column} {text:?} names the SDK detection property {property}, which may only choose the dialog's texts"
                    ));
                }
            }
        }
    }
    out
}

/// SG2-42 (C1-F01): the test-only injected-failure package of MSI-T3 carries the property `PERFY_TEST_VARIANT`
/// and the deferred action `PerfyTestInjectedFailure`; either marker refuses the package, whatever the other
/// rules say, so it can never be linted, recorded, staged as a package or shipped.
pub fn test_variant(p: &Package) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(value) = p.property("PERFY_TEST_VARIANT") {
        out.push(format!(
            "test-only package variant (PERFY_TEST_VARIANT={value}): never stage it as a package or ship it"
        ));
    }
    if p.find("CustomAction", "Action", "PerfyTestInjectedFailure")
        .is_some()
    {
        out.push(
            "test-only package variant (custom action PerfyTestInjectedFailure): never stage it as a package or \
             ship it"
                .into(),
        );
    }
    out
}

/// Every rule.
pub fn check(p: &Package, dll_sha256: &str, icon_sha256: &str, vc: &VcRuntime) -> Vec<String> {
    let mut out = summary(p);
    out.extend(tables(p));
    out.extend(properties(p));
    out.extend(features(p));
    out.extend(custom_actions(p, dll_sha256));
    out.extend(icon(p, icon_sha256));
    out.extend(sequences(p));
    out.extend(services(p));
    out.extend(registry(p));
    out.extend(layout(p));
    out.extend(formatted(p));
    out.extend(rmsdk_property(p));
    out.extend(prerequisite(p, vc));
    out.extend(ui(p));
    out.extend(test_variant(p));
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::golden;
    use crate::model::Summary;
    use perfy_win::msi::Table;

    /// SHA-256 of an empty stream (the golden form has no stream content).
    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    /// The pin of `xtask/src/vcredist.rs` as the golden records it.
    fn vc() -> VcRuntime {
        VcRuntime {
            min: "14.51.36247.0".into(),
            search: "14.51.36246.65535".into(),
        }
    }

    /// The reviewed tables with a valid summary and a concrete version.
    fn reviewed() -> Package {
        let mut p = golden::parse(include_str!("../../../../installer/expected/tables.txt"));
        p.summary = Summary {
            template: "x64;1033".into(),
            package_code: "{63A2102F-A568-43CA-8B14-4E99B22B1956}".into(),
            page_count: 500,
            word_count: 2,
            security: 2,
        };
        for table in p.tables.values_mut() {
            for row in &mut table.rows {
                for f in row.iter_mut() {
                    if *f == Field::Str("<version>".into()) {
                        *f = Field::Str("0.1.7".into());
                    }
                }
            }
        }
        p
    }

    fn set_cell(
        p: &mut Package,
        table: &str,
        key_col: &str,
        key: &str,
        column: &str,
        value: Field,
    ) {
        let t = p.tables.get_mut(table).expect("table");
        let k = t
            .columns
            .iter()
            .position(|c| c == key_col)
            .expect("key column");
        let c = t.columns.iter().position(|c| c == column).expect("column");
        let row = t
            .rows
            .iter_mut()
            .find(|r| r[k] == Field::Str(key.into()))
            .expect("row");
        row[c] = value;
    }

    /// Replaces the condition of the SDK dialog's ControlCondition row `control` / `action`.
    fn set_control_condition(p: &mut Package, control: &str, action: &str, condition: &str) {
        let t = p.tables.get_mut("ControlCondition").expect("table");
        let row = t
            .rows
            .iter_mut()
            .find(|r| r[0] == s(SDK_DIALOG) && r[1] == s(control) && r[2] == s(action))
            .expect("row");
        row[3] = s(condition);
    }

    fn push_row(p: &mut Package, table: &str, row: Vec<Field>) {
        p.tables
            .entry(table.into())
            .or_insert_with(|| Table {
                name: table.into(),
                columns: vec![],
                types: vec![],
                rows: vec![],
            })
            .rows
            .push(row);
    }

    fn s(text: &str) -> Field {
        Field::Str(text.into())
    }

    #[test]
    fn the_reviewed_tables_pass() {
        let found = check(&reviewed(), EMPTY, EMPTY, &vc());
        assert!(found.is_empty(), "{found:#?}");
    }

    /// Each deviation the design forbids is reported (one variant per rule family at least).
    #[test]
    fn every_forbidden_variant_is_reported() {
        type Edit = fn(&mut Package);
        let variants: Vec<(&str, Edit)> = vec![
            ("Word Count", |p| p.summary.word_count = 10),
            ("Template", |p| p.summary.template = "Intel;1033".into()),
            ("Security", |p| p.summary.security = 0),
            ("forbidden table SelfReg", |p| {
                push_row(p, "SelfReg", vec![])
            }),
            ("forbidden table WixFragment", |p| {
                push_row(p, "WixFragment", vec![])
            }),
            ("Property: unexpected MSIINSTALLPERUSER", |p| {
                push_row(p, "Property", vec![s("MSIINSTALLPERUSER"), s("1")]);
            }),
            ("SecureCustomProperties", |p| {
                set_cell(
                    p,
                    "Property",
                    "Property",
                    "SecureCustomProperties",
                    "Value",
                    s("READER_SID;WIX_UPGRADE_DETECTED"),
                );
            }),
            ("feature Core can be advertised", |p| {
                set_cell(
                    p,
                    "Feature",
                    "Feature",
                    "Core",
                    "Attributes",
                    Field::Int(16),
                );
            }),
            ("forbidden type 1025", |p| {
                set_cell(
                    p,
                    "CustomAction",
                    "Action",
                    "PerfyConfigure",
                    "Type",
                    Field::Int(1025),
                );
            }),
            ("forbidden type 3090", |p| {
                set_cell(
                    p,
                    "CustomAction",
                    "Action",
                    "PerfyPurge",
                    "Type",
                    Field::Int(3090),
                );
            }),
            ("CustomAction: unexpected PerfyRunExe", |p| {
                push_row(
                    p,
                    "CustomAction",
                    vec![
                        s("PerfyRunExe"),
                        Field::Int(3090),
                        s("PerfyExe"),
                        s(""),
                        Field::Null,
                    ],
                );
            }),
            ("SHA-256", |p| {
                set_cell(
                    p,
                    "Binary",
                    "Name",
                    "PerfySetup",
                    "Data",
                    Field::Stream(b"other".to_vec()),
                );
            }),
            ("Icon perfy.ico has SHA-256", |p| {
                set_cell(
                    p,
                    "Icon",
                    "Name",
                    "perfy.ico",
                    "Data",
                    Field::Stream(b"other".to_vec()),
                );
            }),
            ("Icon: unexpected other.ico", |p| {
                push_row(p, "Icon", vec![s("other.ico"), Field::Stream(Vec::new())]);
            }),
            ("property ARPPRODUCTICON", |p| {
                set_cell(
                    p,
                    "Property",
                    "Property",
                    "ARPPRODUCTICON",
                    "Value",
                    s("other.ico"),
                );
            }),
            ("Shortcut: missing", |p| {
                set_cell(
                    p,
                    "Shortcut",
                    "Shortcut",
                    "PerfyStartMenu",
                    "Icon_",
                    Field::Null,
                );
            }),
            ("PerfyConfigure runs on", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "PerfyConfigure",
                    "Condition",
                    s("1"),
                );
            }),
            ("PerfyUnconfigure runs on", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "PerfyUnconfigure",
                    "Condition",
                    s(r#"REMOVE~="ALL""#),
                );
            }),
            ("right before", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "PerfyConfigureRollback",
                    "Sequence",
                    Field::Int(5860),
                );
            }),
            ("sequenced in InstallUISequence", |p| {
                push_row(
                    p,
                    "InstallUISequence",
                    vec![s("PerfyConfigure"), Field::Null, Field::Int(1100)],
                );
            }),
            ("ServiceInstall PerfyService", |p| {
                set_cell(
                    p,
                    "ServiceInstall",
                    "ServiceInstall",
                    "PerfyService",
                    "StartName",
                    s("LocalSystem"),
                );
            }),
            ("ServiceInstall PerfyService", |p| {
                set_cell(
                    p,
                    "ServiceInstall",
                    "ServiceInstall",
                    "PerfyService",
                    "Arguments",
                    Field::Null,
                );
            }),
            ("MsiServiceConfig", |p| {
                set_cell(
                    p,
                    "MsiServiceConfig",
                    "MsiServiceConfig",
                    "Perfy.RP",
                    "Argument",
                    s("SeChangeNotifyPrivilege[~]SeImpersonatePrivilege"),
                );
            }),
            ("literal SIDs", |p| {
                p.tables.get_mut("MsiLockPermissionsEx").unwrap().rows[0][3] =
                    s("D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)");
            }),
            ("contains READER_SID", |p| {
                push_row(
                    p,
                    "Registry",
                    vec![
                        s("x"),
                        Field::Int(2),
                        s("Software\\Perfy"),
                        s("ReaderSid"),
                        s("[READER_SID]"),
                        s("Agent"),
                    ],
                );
            }),
            ("Registry: unexpected 1 Software", |p| {
                push_row(
                    p,
                    "Registry",
                    vec![
                        s("y"),
                        Field::Int(1),
                        s("Software\\Perfy"),
                        s("X"),
                        s("1"),
                        s("Agent"),
                    ],
                );
            }),
            ("Directory: unexpected DATA", |p| {
                push_row(
                    p,
                    "Directory",
                    vec![s("DATA"), s("CommonAppDataFolder"), s("Perfy")],
                );
            }),
            ("Shortcut", |p| {
                set_cell(
                    p,
                    "Shortcut",
                    "Shortcut",
                    "PerfyStartMenu",
                    "Arguments",
                    s("--x"),
                );
            }),
            ("contains [%", |p| {
                set_cell(
                    p,
                    "Property",
                    "Property",
                    "ARPNOMODIFY",
                    "Value",
                    s("[%TEMP]"),
                );
            }),
            ("RemoveExistingProducts", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "RemoveExistingProducts",
                    "Sequence",
                    Field::Int(6650),
                );
            }),
            ("LaunchCondition NOT RollbackDisabled", |p| {
                let t = p.tables.get_mut("LaunchCondition").unwrap();
                t.rows.retain(|r| r[0] != s("NOT RollbackDisabled"));
            }),
            // SG2-F43: the VC runtime prerequisite.
            ("AppSearch: unexpected", |p| {
                push_row(p, "AppSearch", vec![s("OTHER"), s("PerfyVcRuntimeFile")]);
            }),
            ("Signature: unexpected", |p| {
                set_cell(
                    p,
                    "Signature",
                    "Signature",
                    "PerfyVcRuntimeFile",
                    "FileName",
                    s("vcruntime140_1.dll"),
                );
            }),
            ("Signature: unexpected", |p| {
                set_cell(
                    p,
                    "Signature",
                    "Signature",
                    "PerfyVcRuntimeFile",
                    "MinVersion",
                    s("14.0.0.0"),
                );
            }),
            ("DrLocator: unexpected", |p| {
                set_cell(
                    p,
                    "DrLocator",
                    "Signature_",
                    "PerfySystem64Search",
                    "Path",
                    s("[INSTALLFOLDER]"),
                );
            }),
            ("DrLocator: unexpected", |p| {
                set_cell(
                    p,
                    "DrLocator",
                    "Signature_",
                    "PerfySystem64Search",
                    "Depth",
                    Field::Int(2),
                );
            }),
            ("does not start with Installed OR", |p| {
                set_cell(
                    p,
                    "LaunchCondition",
                    "Condition",
                    VC_CONDITION,
                    "Condition",
                    s("PERFY_VCRUNTIME140"),
                );
            }),
            ("LaunchCondition: unexpected 1", |p| {
                push_row(p, "LaunchCondition", vec![s("1"), s("x")]);
            }),
            ("version 14.51.36247.0 or newer", |p| {
                set_cell(
                    p,
                    "LaunchCondition",
                    "Condition",
                    VC_CONDITION,
                    "Description",
                    s("Perfy needs the runtime."),
                );
            }),
            ("AppSearch is not in InstallExecuteSequence", |p| {
                let t = p.tables.get_mut("InstallExecuteSequence").unwrap();
                t.rows.retain(|r| r[0] != s("AppSearch"));
            }),
            ("does not come before LaunchConditions", |p| {
                set_cell(
                    p,
                    "InstallUISequence",
                    "Action",
                    "AppSearch",
                    "Sequence",
                    Field::Int(150),
                );
            }),
            ("unexpected table CompLocator", |p| {
                push_row(p, "CompLocator", vec![]);
            }),
            // M5.242: the Windows 11 condition and its registry search.
            ("RegLocator: unexpected", |p| {
                set_cell(
                    p,
                    "RegLocator",
                    "Signature_",
                    "PerfyOsBuildSearch",
                    "Type",
                    Field::Int(2),
                );
            }),
            ("RegLocator: unexpected", |p| {
                set_cell(
                    p,
                    "RegLocator",
                    "Signature_",
                    "PerfyOsBuildSearch",
                    "Name",
                    s("CurrentBuild"),
                );
            }),
            ("AppSearch: missing PERFY_OS_BUILD", |p| {
                let t = p.tables.get_mut("AppSearch").unwrap();
                t.rows.retain(|r| r[0] != s("PERFY_OS_BUILD"));
            }),
            (
                "LaunchCondition VersionNT64 AND PERFY_OS_BUILD >= 22000 is missing",
                |p| {
                    set_cell(
                        p,
                        "LaunchCondition",
                        "Condition",
                        OS_CONDITION,
                        "Condition",
                        s("VersionNT64 AND VersionNT >= 603"),
                    );
                },
            ),
            ("(build 22000 or later)", |p| {
                set_cell(
                    p,
                    "LaunchCondition",
                    "Condition",
                    OS_CONDITION,
                    "Description",
                    s("Perfy needs 64-bit Windows 11."),
                );
            }),
            // C1-F04: FrameTiming keeps its component.
            (
                "FeatureComponents: missing FrameTiming/FrameTimingMarker",
                |p| {
                    let t = p.tables.get_mut("FeatureComponents").unwrap();
                    t.rows.retain(|r| r[0] != s("FrameTiming"));
                },
            ),
            // C1-F03: the refusal of REMOVE=Core.
            ("PerfyRefuseCoreRemoval runs on", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "PerfyRefuseCoreRemoval",
                    "Condition",
                    s(r#"Installed AND (&Core=2)"#),
                );
            }),
            (
                "PerfyRefuseCoreRemoval (1450) is not between CostFinalize",
                |p| {
                    set_cell(
                        p,
                        "InstallExecuteSequence",
                        "Action",
                        "PerfyRefuseCoreRemoval",
                        "Sequence",
                        Field::Int(1450),
                    );
                },
            ),
            (
                "PerfyRefuseCoreRemoval is not in InstallExecuteSequence",
                |p| {
                    let t = p.tables.get_mut("InstallExecuteSequence").unwrap();
                    t.rows.retain(|r| r[0] != s("PerfyRefuseCoreRemoval"));
                },
            ),
            // C1-F02: the standard actions behind the launch conditions and the upgrade logic.
            ("LaunchConditions is not in InstallExecuteSequence", |p| {
                let t = p.tables.get_mut("InstallExecuteSequence").unwrap();
                t.rows.retain(|r| r[0] != s("LaunchConditions"));
            }),
            (
                "FindRelatedProducts is not in InstallExecuteSequence",
                |p| {
                    let t = p.tables.get_mut("InstallExecuteSequence").unwrap();
                    t.rows.retain(|r| r[0] != s("FindRelatedProducts"));
                },
            ),
            (
                "MigrateFeatureStates is not in InstallExecuteSequence",
                |p| {
                    let t = p.tables.get_mut("InstallExecuteSequence").unwrap();
                    t.rows.retain(|r| r[0] != s("MigrateFeatureStates"));
                },
            ),
            ("LaunchConditions has a condition", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "LaunchConditions",
                    "Condition",
                    s("UILevel > 3"),
                );
            }),
            (
                "MigrateFeatureStates (1450) does not come before InstallValidate",
                |p| {
                    set_cell(
                        p,
                        "InstallExecuteSequence",
                        "Action",
                        "MigrateFeatureStates",
                        "Sequence",
                        Field::Int(1450),
                    );
                },
            ),
            // M4b.10: the refusal of a feature change without PERFY_RECONFIGURE.
            ("PerfyRefuseUnreconfiguredChange runs on", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "PerfyRefuseUnreconfiguredChange",
                    "Condition",
                    s(
                        r#"Installed AND NOT REMOVE~="ALL" AND NOT PERFY_RECONFIGURE="1" AND ((&FrameTiming=3) AND NOT (!FrameTiming=3))"#,
                    ),
                );
            }),
            // SG4-F09: the condition as it was before the REINSTALL term (a feature change combined with REINSTALL ran
            // without the feature actions and was not refused).
            ("PerfyRefuseUnreconfiguredChange runs on", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "PerfyRefuseUnreconfiguredChange",
                    "Condition",
                    s(concat!(
                        r#"Installed AND NOT REMOVE~="ALL" AND NOT PERFY_RECONFIGURE="1" AND "#,
                        "(((&FrameTiming=3) AND NOT (!FrameTiming=3)) OR ((&FrameTiming=2) AND (!FrameTiming=3)) OR ",
                        "((&Broker=3) AND NOT (!Broker=3)) OR ((&Broker=2) AND (!Broker=3)))"
                    )),
                );
            }),
            (
                "PerfyRefuseUnreconfiguredChange is not in InstallExecuteSequence",
                |p| {
                    let t = p.tables.get_mut("InstallExecuteSequence").unwrap();
                    t.rows
                        .retain(|r| r[0] != s("PerfyRefuseUnreconfiguredChange"));
                },
            ),
            // M4b.6, SG3b-03, SG3b-09, SG3b-10: the Broker feature.
            ("ServiceInstall PerfyBrokerService", |p| {
                set_cell(
                    p,
                    "ServiceInstall",
                    "ServiceInstall",
                    "PerfyBrokerService",
                    "StartName",
                    s(r"NT AUTHORITY\LocalService"),
                );
            }),
            ("ServiceInstall PerfyBrokerService", |p| {
                set_cell(
                    p,
                    "ServiceInstall",
                    "ServiceInstall",
                    "PerfyBrokerService",
                    "StartType",
                    Field::Int(3),
                );
            }),
            ("ServiceInstall PerfyBrokerService", |p| {
                set_cell(
                    p,
                    "ServiceInstall",
                    "ServiceInstall",
                    "PerfyBrokerService",
                    "Arguments",
                    s("--console"),
                );
            }),
            ("MsiServiceConfig: unexpected PerfyBroker 5 6", |p| {
                set_cell(
                    p,
                    "MsiServiceConfig",
                    "MsiServiceConfig",
                    "PerfyBroker.RP",
                    "Argument",
                    s("SeChangeNotifyPrivilege[~]SeLoadDriverPrivilege"),
                );
            }),
            ("MsiServiceConfig: missing PerfyBroker 5 5", |p| {
                let t = p.tables.get_mut("MsiServiceConfig").unwrap();
                t.rows.retain(|r| r[0] != s("PerfyBroker.SS"));
            }),
            ("ServiceControl: unexpected PerfyBroker 162", |p| {
                set_cell(
                    p,
                    "ServiceControl",
                    "ServiceControl",
                    "PerfyBrokerServiceControl",
                    "Event",
                    Field::Int(162),
                );
            }),
            ("MsiLockPermissionsEx: unexpected PerfyBrokerService", |p| {
                let t = p.tables.get_mut("MsiLockPermissionsEx").unwrap();
                for row in &mut t.rows {
                    if row[1] == s("PerfyBrokerService") {
                        row[3] = s("D:(A;;GA;;;S-1-5-11)");
                    }
                }
            }),
            // A broker action that would run on a repair, and a removal not tied to an admin feature change.
            ("PerfyBrokerOn runs on", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "PerfyBrokerOn",
                    "Condition",
                    s("(&Broker=3) OR (!Broker=3)"),
                );
            }),
            ("PerfyBrokerOnRollback runs on", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "PerfyBrokerOnRollback",
                    "Condition",
                    s(r#"(&Broker=3) AND (NOT Installed OR PERFY_RECONFIGURE="1")"#),
                );
            }),
            ("PerfyBrokerOff runs on", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "PerfyBrokerOff",
                    "Condition",
                    s("(&Broker=2) AND (!Broker=3)"),
                );
            }),
            ("rollback PerfyBrokerOffRollback", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "PerfyBrokerOffRollback",
                    "Sequence",
                    Field::Int(6590),
                );
            }),
            // RmsdkDir from an unvalidated property: a Registry row, another setter, a Property default, a
            // secure property, a changed setter text.
            ("names RMSDK_DIR outside the validated setter", |p| {
                push_row(
                    p,
                    "Registry",
                    vec![
                        s("z"),
                        Field::Int(2),
                        s("Software\\Perfy"),
                        s("RmsdkDir"),
                        s("[RMSDK_DIR]"),
                        s("Broker"),
                    ],
                );
            }),
            ("names RMSDK_DIR outside the validated setter", |p| {
                set_cell(
                    p,
                    "CustomAction",
                    "Action",
                    "SetPerfyConfigure",
                    "Target",
                    s(
                        "v=1;root=[CommonAppDataFolder]Perfy;install=[INSTALLFOLDER];reader=[RMSDK_DIR]",
                    ),
                );
            }),
            ("names RMSDK_DIR outside the validated setter", |p| {
                push_row(p, "Property", vec![s("RMSDK_DIR"), s(r"C:\SDK\bin")]);
            }),
            // M9.12: PawnioDir from an unvalidated property.
            ("names PAWNIO_DIR outside the validated setter", |p| {
                push_row(
                    p,
                    "Property",
                    vec![s("PAWNIO_DIR"), s(r"C:\Users\Public\PawnIO")],
                );
            }),
            ("names PAWNIO_DIR outside the validated setter", |p| {
                set_cell(
                    p,
                    "CustomAction",
                    "Action",
                    "SetPerfyConfigure",
                    "Target",
                    s(
                        "v=1;root=[CommonAppDataFolder]Perfy;install=[INSTALLFOLDER];reader=[PAWNIO_DIR]",
                    ),
                );
            }),
            ("File: missing PawnioLpcIoBin", |p| {
                let t = p.tables.get_mut("File").unwrap();
                t.rows.retain(|r| r[0] != s("PawnioLpcIoBin"));
            }),
            ("names RMSDK_DIR outside the validated setter", |p| {
                set_cell(
                    p,
                    "Property",
                    "Property",
                    "SecureCustomProperties",
                    "Value",
                    s("RMSDK_DIR;WIX_DOWNGRADE_DETECTED;WIX_UPGRADE_DETECTED"),
                );
            }),
            ("custom action SetPerfyBrokerOn is", |p| {
                set_cell(
                    p,
                    "CustomAction",
                    "Action",
                    "SetPerfyBrokerOn",
                    "Target",
                    s("v=1;rmsdk=[%RMSDK_DIR]"),
                );
            }),
            (
                "Registry: missing 2 SYSTEM\\CurrentControlSet\\Services\\EventLog\\Application\\PerfyBroker | EventMessageFile",
                |p| {
                    let t = p.tables.get_mut("Registry").unwrap();
                    for row in &mut t.rows {
                        if row[3] == s("EventMessageFile") && row[5] == s("Broker") {
                            row[4] = s(r"C:\Program Files\Perfy\perfy-collector.exe");
                        }
                    }
                },
            ),
            // SG2-42 / C1-F01: the test-only variant, by either marker.
            (
                "test-only package variant (PERFY_TEST_VARIANT=injected-failure)",
                |p| {
                    push_row(
                        p,
                        "Property",
                        vec![s("PERFY_TEST_VARIANT"), s("injected-failure")],
                    );
                },
            ),
            (
                "test-only package variant (custom action PerfyTestInjectedFailure)",
                |p| {
                    push_row(
                        p,
                        "CustomAction",
                        vec![
                            s("PerfyTestInjectedFailure"),
                            Field::Int(DEFERRED),
                            s("PerfySetup"),
                            s("PerfyTestInjectedFailure"),
                            Field::Null,
                        ],
                    );
                },
            ),
        ];
        for (what, edit) in variants {
            let mut p = reviewed();
            edit(&mut p);
            let found = check(&p, EMPTY, EMPTY, &vc());
            assert!(
                found.iter().any(|f| f.contains(what)),
                "variant {what}: {found:#?}"
            );
        }
    }

    /// The link control of the SDK dialog in `p`, with `text`.
    fn set_link(p: &mut Package, text: &str) {
        let t = p.tables.get_mut("Control").unwrap();
        for row in &mut t.rows {
            if row[0] == s(SDK_DIALOG) && row[1] == s(SDK_LINK_CONTROL) {
                row[9] = s(text);
            }
        }
    }

    /// One control row of the Control table (Dialog_, Control, Type, X, Y, Width, Height, Attributes, Property,
    /// Text, Control_Next, Help).
    fn control(dialog: &str, name: &str, kind: &str, property: &str, text: &str) -> Vec<Field> {
        vec![
            s(dialog),
            s(name),
            s(kind),
            Field::Int(15),
            Field::Int(200),
            Field::Int(100),
            Field::Int(12),
            Field::Int(3),
            if property.is_empty() {
                Field::Null
            } else {
                s(property)
            },
            s(text),
            Field::Null,
            Field::Null,
        ]
    }

    /// DEC-79 / DEC-114: the setup dialogs may open only AMD's fixed page, through the one
    /// Hyperlink control, from the user-interface sequence; they run no action and set no property or feature
    /// state; the SDK detection only chooses texts. Each mutation is refused with its reason.
    #[test]
    fn the_setup_dialogs_open_only_the_fixed_page_and_change_nothing() {
        type Edit = fn(&mut Package);
        let variants: Vec<(&str, Edit)> = vec![
            // A changed address, another site, a property-controlled address.
            ("the download link is", |p| {
                set_link(
                    p,
                    r#"<a href="https://www.amd.com/en/support/download/drivers.html">Download page</a>"#,
                );
            }),
            ("the download link is", |p| {
                set_link(
                    p,
                    r#"<a href="http://www.amd.com/en/developer/ryzen-master-monitoring-sdk.html">Download page</a>"#,
                );
            }),
            ("the download link is", |p| {
                set_link(p, r#"<a href="[PERFY_SDK_PAGE]">Download page</a>"#);
            }),
            ("the download link is", |p| {
                set_link(
                    p,
                    &format!(r#"<a href="{SDK_PAGE}?[ProductCode]">Download page</a>"#),
                );
            }),
            // A second link, an address in another control.
            ("is another hyperlink", |p| {
                push_row(
                    p,
                    "Control",
                    control(
                        "PerfyExitDlg",
                        "Link",
                        "Hyperlink",
                        "",
                        r#"<a href="https://example.com">x</a>"#,
                    ),
                );
            }),
            ("2 Hyperlink controls", |p| {
                push_row(
                    p,
                    "Control",
                    control("PerfyExitDlg", "Link", "Hyperlink", "", &sdk_link()),
                );
            }),
            ("names a web address or link", |p| {
                push_row(
                    p,
                    "Control",
                    control(
                        "PerfyExitDlg",
                        "Note",
                        "Text",
                        "",
                        "See https://example.com/x",
                    ),
                );
            }),
            ("names a web address or link", |p| {
                set_cell(
                    p,
                    "Control",
                    "Control",
                    SDK_ADDRESS_CONTROL,
                    "Text",
                    s("https://example.com/ryzen-master-monitoring-sdk.html"),
                );
            }),
            // The link shown in an elevated user-interface process.
            (
                "ControlCondition: missing PerfySdkDlg | Download | Hide",
                |p| {
                    let t = p.tables.get_mut("ControlCondition").unwrap();
                    for row in &mut t.rows {
                        if row[1] == s(SDK_LINK_CONTROL) && row[2] == s("Hide") {
                            row[3] = s(SDK_FOUND);
                        }
                    }
                },
            ),
            // Install enabled without a reader on a first install.
            (
                "ControlCondition: missing PerfySdkDlg | Install | Disable",
                |p| {
                    let t = p.tables.get_mut("ControlCondition").unwrap();
                    t.rows.retain(|r| r[2] != s("Disable"));
                },
            ),
            // DEC-114, DEC-115: Install enabled always, or for a double-clicked first install (no READER_SID);
            // the upgrade text never shown.
            (
                "ControlCondition: unexpected PerfySdkDlg | Install | Enable | 1",
                |p| set_control_condition(p, "Install", "Enable", "1"),
            ),
            (
                "ControlCondition: unexpected PerfySdkDlg | Install | Enable | NOT Installed",
                |p| set_control_condition(p, "Install", "Enable", "NOT Installed"),
            ),
            (
                "ControlCondition: unexpected PerfySdkDlg | UpgradeHere | Show | 0",
                |p| set_control_condition(p, "UpgradeHere", "Show", "0"),
            ),
            // Code run from a control: a type-34 action opening the page from a DoAction event.
            (
                "control event DoAction of PerfySdkDlg/Download is not EndDialog",
                |p| {
                    push_row(
                        p,
                        "ControlEvent",
                        vec![
                            s(SDK_DIALOG),
                            s(SDK_LINK_CONTROL),
                            s("DoAction"),
                            s("PerfyOpenSdkPage"),
                            s("1"),
                            Field::Int(1),
                        ],
                    );
                },
            ),
            ("CustomAction: unexpected PerfyOpenSdkPage", |p| {
                push_row(
                    p,
                    "CustomAction",
                    vec![
                        s("PerfyOpenSdkPage"),
                        Field::Int(226),
                        s("WindowsFolder"),
                        s(&format!("\"[WindowsFolder]explorer.exe\" \"{SDK_PAGE}\"")),
                        Field::Null,
                    ],
                );
            }),
            // The same action placed in the execute sequence (elevated, also in /qn runs).
            (
                "custom action PerfyOpenSdkPage has the forbidden type 226",
                |p| {
                    push_row(
                        p,
                        "CustomAction",
                        vec![
                            s("PerfyOpenSdkPage"),
                            Field::Int(226),
                            s("WindowsFolder"),
                            s(&format!("\"[WindowsFolder]explorer.exe\" \"{SDK_PAGE}\"")),
                            Field::Null,
                        ],
                    );
                    push_row(
                        p,
                        "InstallExecuteSequence",
                        vec![s("PerfyOpenSdkPage"), s("NOT Installed"), Field::Int(1299)],
                    );
                },
            ),
            // Property and feature-state events: the broker selected or RMSDK_DIR set from the dialog.
            (
                "control event AddLocal of PerfySdkDlg/Install is not EndDialog",
                |p| {
                    push_row(
                        p,
                        "ControlEvent",
                        vec![
                            s(SDK_DIALOG),
                            s("Install"),
                            s("AddLocal"),
                            s("Broker"),
                            s(SDK_FOUND),
                            Field::Int(0),
                        ],
                    );
                },
            ),
            (
                "control event [PERFY_RECONFIGURE] of PerfySdkDlg/Install is not EndDialog",
                |p| {
                    push_row(
                        p,
                        "ControlEvent",
                        vec![
                            s(SDK_DIALOG),
                            s("Install"),
                            s("[PERFY_RECONFIGURE]"),
                            s("1"),
                            s("1"),
                            Field::Int(0),
                        ],
                    );
                },
            ),
            (
                "control event NewDialog of PerfySdkDlg/Install is not EndDialog",
                |p| {
                    set_cell(
                        p,
                        "ControlEvent",
                        "Control_",
                        "Install",
                        "Event",
                        s("NewDialog"),
                    );
                },
            ),
            // An input control.
            (
                "control PerfySdkDlg/Folder has the forbidden type PathEdit",
                |p| {
                    push_row(
                        p,
                        "Control",
                        control(SDK_DIALOG, "Folder", "PathEdit", "RMSDK_DIR", ""),
                    );
                },
            ),
            (
                "control PerfySdkDlg/Broker binds the property ADDLOCAL",
                |p| {
                    push_row(
                        p,
                        "Control",
                        control(SDK_DIALOG, "Broker", "CheckBox", "ADDLOCAL", "Broker"),
                    );
                },
            ),
            ("ListBox: authored rows", |p| {
                push_row(
                    p,
                    "ListBox",
                    vec![s("FileInUseProcess"), Field::Int(1), s("x"), s("x")],
                );
            }),
            // The dialogs: shown in a maintenance run, or sequenced in an execute sequence.
            (
                "dialog sequence: unexpected InstallUISequence | PerfySdkDlg | 1 | 1298",
                |p| {
                    set_cell(
                        p,
                        "InstallUISequence",
                        "Action",
                        SDK_DIALOG,
                        "Condition",
                        s("1"),
                    );
                },
            ),
            (
                "dialog sequence: unexpected InstallExecuteSequence | PerfySdkDlg",
                |p| {
                    push_row(
                        p,
                        "InstallExecuteSequence",
                        vec![s(SDK_DIALOG), s("NOT Installed"), Field::Int(1299)],
                    );
                },
            ),
            ("Dialog: unexpected PerfyBrokerDlg", |p| {
                push_row(
                    p,
                    "Dialog",
                    vec![
                        s("PerfyBrokerDlg"),
                        Field::Int(50),
                        Field::Int(50),
                        Field::Int(370),
                        Field::Int(270),
                        Field::Int(3),
                        s("x"),
                        s("Install"),
                        Field::Null,
                        Field::Null,
                    ],
                );
            }),
            // The detection: another folder, a property-controlled folder, a result that selects the broker.
            ("DrLocator: unexpected PerfyRmsdkPlatformDir", |p| {
                set_cell(
                    p,
                    "DrLocator",
                    "Signature_",
                    "PerfyRmsdkPlatformDir",
                    "Path",
                    s(r"C:\Program Files (x86)\AMD\RyzenMasterMonitoringSDK\bin"),
                );
            }),
            ("DrLocator: unexpected PerfyRmsdkDeviceDir", |p| {
                set_cell(
                    p,
                    "DrLocator",
                    "Signature_",
                    "PerfyRmsdkDeviceDir",
                    "Path",
                    s("[RMSDK_DIR]"),
                );
            }),
            ("DrLocator: unexpected PerfyRmsdkDeviceDir", |p| {
                set_cell(
                    p,
                    "DrLocator",
                    "Signature_",
                    "PerfyRmsdkDeviceDir",
                    "Depth",
                    Field::Int(3),
                );
            }),
            (
                "names the SDK detection property PERFY_RMSDK_PLATFORM",
                |p| {
                    set_cell(
                        p,
                        "InstallExecuteSequence",
                        "Action",
                        "PerfyBrokerOn",
                        "Condition",
                        s("PERFY_RMSDK_PLATFORM AND (&Broker=3)"),
                    );
                },
            ),
            ("names the SDK detection property PERFY_RMSDK_DEVICE", |p| {
                set_cell(
                    p,
                    "CustomAction",
                    "Action",
                    "SetPerfyBrokerOn",
                    "Target",
                    s("v=1;rmsdk=[PERFY_RMSDK_DEVICE];pawnio=[PAWNIO_DIR]"),
                );
            }),
            ("property ErrorDialog", |p| {
                set_cell(
                    p,
                    "Property",
                    "Property",
                    "ErrorDialog",
                    "Value",
                    s("PerfySdkDlg"),
                );
            }),
        ];
        for (what, edit) in variants {
            let mut p = reviewed();
            edit(&mut p);
            let found = check(&p, EMPTY, EMPTY, &vc());
            assert!(
                found.iter().any(|f| f.contains(what)),
                "variant {what}: {found:#?}"
            );
        }
    }

    /// DEC-115 (the user reversed the BC-270 guard of DEC-114): a double-clicked upgrade runs from any folder. The
    /// package has no source-folder guard, nothing in it names `OriginalDatabase`, and Install's conditions are
    /// exactly `READER_SID OR WIX_UPGRADE_DETECTED` and its negation. Restoring the guard, a source-folder test in the
    /// dialog, or a custom action that would run on repair is refused (architecture.md §7.5: no custom action runs
    /// on repair, so the registered source folder is never read by Perfy's code).
    #[test]
    fn a_double_clicked_upgrade_runs_from_any_folder() {
        const GUARD: &str = "PerfyRefuseUserWritableSource";
        let p = reviewed();
        assert!(ACTIONS.iter().all(|a| a.name != GUARD));
        assert!(p.find("CustomAction", "Action", GUARD).is_none());
        assert!(p.find("InstallExecuteSequence", "Action", GUARD).is_none());
        for (name, table) in &p.tables {
            for row in &table.rows {
                for f in row {
                    if let Field::Str(text) = f {
                        assert!(
                            !text.to_ascii_lowercase().contains("originaldatabase"),
                            "{name}: {text}"
                        );
                    }
                }
            }
        }
        let install: Vec<String> = control_conditions()
            .into_iter()
            .filter(|c| c.starts_with(&format!("{SDK_DIALOG} | Install | ")))
            .collect();
        assert_eq!(
            install,
            [
                format!(
                    "{SDK_DIALOG} | Install | Disable | NOT (READER_SID OR WIX_UPGRADE_DETECTED)"
                ),
                format!("{SDK_DIALOG} | Install | Enable | READER_SID OR WIX_UPGRADE_DETECTED"),
            ]
        );
        type Edit = fn(&mut Package);
        let variants: Vec<(&str, Edit)> = vec![
            // The M3b.17 guard restored.
            (
                "CustomAction: unexpected PerfyRefuseUserWritableSource",
                |p| {
                    push_row(
                        p,
                        "CustomAction",
                        vec![
                            s("PerfyRefuseUserWritableSource"),
                            Field::Int(ERROR_ACTION),
                            s(""),
                            s(r"Copy the package to C:\Program Files\Perfy Setup\."),
                            Field::Null,
                        ],
                    );
                    push_row(
                        p,
                        "InstallExecuteSequence",
                        vec![
                            s("PerfyRefuseUserWritableSource"),
                            s(
                                r#"NOT Installed AND NOT READER_SID AND WIX_UPGRADE_DETECTED AND NOT (OriginalDatabase ~<< "C:\Program Files\Perfy Setup\")"#,
                            ),
                            Field::Int(1003),
                        ],
                    );
                },
            ),
            // Install enabled only from one folder.
            (
                "ControlCondition: unexpected PerfySdkDlg | Install | Enable | READER_SID OR (WIX_UPGRADE_DETECTED AND OriginalDatabase ~<< ",
                |p| {
                    set_control_condition(
                        p,
                        "Install",
                        "Enable",
                        r#"READER_SID OR (WIX_UPGRADE_DETECTED AND OriginalDatabase ~<< "C:\Program Files\Perfy Setup\")"#,
                    );
                },
            ),
            // A custom action that would run on repair (REINSTALL) or on every maintenance run.
            ("PerfyConfigure runs on", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "PerfyConfigure",
                    "Condition",
                    s("NOT Installed OR REINSTALL"),
                );
            }),
            ("PerfyCommit runs on", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "PerfyCommit",
                    "Condition",
                    s("Installed"),
                );
            }),
        ];
        for (what, edit) in variants {
            let mut p = reviewed();
            edit(&mut p);
            let found = check(&p, EMPTY, EMPTY, &vc());
            assert!(
                found.iter().any(|f| f.contains(what)),
                "variant {what}: {found:#?}"
            );
        }
    }

    /// The link's address is the fixed https page, literal, and the link is hidden in an elevated user-interface
    /// process.
    #[test]
    fn the_download_link_is_fixed_and_hidden_when_elevated() {
        assert!(SDK_PAGE.starts_with("https://www.amd.com/"));
        assert!(!SDK_PAGE.contains(['[', ']', '{', '}', '%', '"']));
        let link = sdk_link();
        assert!(
            link.starts_with(&format!(r#"<a href="{SDK_PAGE}">"#)),
            "{link}"
        );
        assert!(!link.contains(['[', '{', '%']), "{link}");
        let conditions = control_conditions();
        assert!(conditions.contains(&format!(
            "{SDK_DIALOG} | {SDK_LINK_CONTROL} | Hide | ({SDK_FOUND}) OR MsiRunningElevated"
        )));
        let reviewed = reviewed();
        assert_eq!(
            reviewed
                .rows("Control")
                .iter()
                .filter(|r| r[2] == s("Hyperlink"))
                .map(|r| reviewed.cell("Control", r, "Text"))
                .collect::<Vec<_>>(),
            [link]
        );
    }

    /// SG4-F08: the old product's removal in a major upgrade runs no Perfy action (UPGRADINGPRODUCTCODE), so the
    /// new product's FrameTimingOff (and its rollback twin) must run whenever the new product lacks FrameTiming,
    /// including an explicit ADDLOCAL that omits it; the engine's evaluation of these conditions is
    /// `scripts/dev/msi-truth-table.ps1`. Before SG4-F08 both required PERFY_RECONFIGURE="1" and an installed
    /// product.
    #[test]
    fn a_new_product_without_frametiming_runs_frametiming_off() {
        for name in ["PerfyFrameTimingOff", "PerfyFrameTimingOffRollback"] {
            let c = condition_of(name);
            assert!(
                c.starts_with("(NOT Installed AND NOT (&FrameTiming=3)) OR ("),
                "{name}: {c}"
            );
        }
    }

    /// SG5-F14: likewise the new product's BrokerOff (and its rollback twin) runs whenever the new product lacks
    /// Broker, so a major upgrade that drops the broker removes RmsdkDir and PawnioDir. Before SG5-F14 both
    /// required PERFY_RECONFIGURE="1" and an installed product.
    #[test]
    fn a_new_product_without_broker_runs_broker_off() {
        for name in ["PerfyBrokerOff", "PerfyBrokerOffRollback"] {
            let c = condition_of(name);
            assert!(
                c.starts_with("(NOT Installed AND NOT (&Broker=3)) OR ("),
                "{name}: {c}"
            );
        }
    }

    #[test]
    fn every_custom_action_condition_excludes_repair() {
        for a in &ACTIONS {
            let c = condition_of(a.name);
            assert!(!c.is_empty(), "{}", a.name);
            assert!(
                c.starts_with("NOT Installed")
                    || c.contains("NOT REINSTALL")
                    || (a.kind == ERROR_ACTION && c.ends_with("(&Core=2)"))
                    || (a.kind == ERROR_ACTION
                        && c.starts_with(
                            r#"Installed AND NOT REMOVE~="ALL" AND (NOT PERFY_RECONFIGURE="1" OR REINSTALL) AND "#
                        ))
                    || c.starts_with(r#"REMOVE~="ALL" AND NOT UPGRADINGPRODUCTCODE"#)
                    || c.contains(
                        r#"AND (NOT Installed OR (PERFY_RECONFIGURE="1" AND NOT REINSTALL"#
                    ),
                "{}: {c}",
                a.name
            );
            assert!(
                !c.contains("UserSID") && !c.contains("LogonUser"),
                "{}",
                a.name
            );
        }
    }

    /// Regression (C1-F07, BC-21): streams and storages are an exact set.
    #[test]
    fn streams_and_storages_are_an_exact_set() {
        let names = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let cab = names(&["cab1.cab"]);
        let built = names(&[
            "cab1.cab",
            "Binary.PerfySetup",
            "Icon.perfy.ico",
            "\u{5}SummaryInformation",
        ]);
        assert!(streams(&built, &[], &cab).is_empty());
        let extra = names(&[
            "cab1.cab",
            "Binary.PerfySetup",
            "Icon.perfy.ico",
            "\u{5}SummaryInformation",
            "Binary.Other",
        ]);
        assert!(streams(&extra, &[], &cab)[0].contains("unexpected Binary.Other"));
        let missing = names(&[
            "Binary.PerfySetup",
            "Icon.perfy.ico",
            "\u{5}SummaryInformation",
        ]);
        assert!(streams(&missing, &[], &cab)[0].contains("missing cab1.cab"));
        assert!(streams(&built, &names(&["#transform"]), &cab)[0].contains("storage"));
    }

    /// C1-F07: the per-user folders and the current directory are refused in formatted text.
    #[test]
    fn per_user_folders_and_the_current_directory_are_refused_in_text() {
        for text in [
            "[CURRENTDIRECTORY]x",
            "[FavoritesFolder]a",
            "[SetupExeDir]b.dll",
            "[NetHoodFolder]",
        ] {
            let mut p = reviewed();
            set_cell(
                &mut p,
                "Property",
                "Property",
                "ARPNOMODIFY",
                "Value",
                s(text),
            );
            assert!(
                formatted(&p)
                    .iter()
                    .any(|f| f.starts_with("Property.Value")),
                "{text} passed"
            );
        }
    }

    #[test]
    fn guids_are_upper_case_and_braced() {
        assert!(is_guid("{63A2102F-A568-43CA-8B14-4E99B22B1956}"));
        assert!(!is_guid("{63a2102f-a568-43ca-8b14-4e99b22b1956}"));
        assert!(!is_guid("63A2102F-A568-43CA-8B14-4E99B22B1956"));
        assert!(!is_guid(""));
    }
}
