//! The lint rules (architecture.md §7.1, §7.4, §7.8; gate checklist SG2-17 to SG2-32). Each rule is a pure
//! function over the loaded package and names what it found. The expectations are written out here, from the
//! design, independently of `installer/perfy.wxs`, so a change of the source that the design does not allow
//! fails even before the golden diff is reviewed.

use super::cond;
use super::model::Package;
use super::plan;
use perfy_win::msi::Field;
use std::collections::BTreeSet;

/// The tables the package consists of; any other table is a problem.
pub const EXPECTED_TABLES: [&str; 38] = [
    "AdminExecuteSequence",
    "AdminUISequence",
    "AdvtExecuteSequence",
    "AppSearch",
    "Binary",
    // Item 211: the check boxes of the optional components and of the data deletion ([`ui`]).
    "CheckBox",
    "Component",
    // DEC-79 / DEC-114: the setup dialogs ([`ui`]).
    "Control",
    "ControlCondition",
    "ControlEvent",
    "CustomAction",
    "Dialog",
    "Directory",
    "DrLocator",
    // Item 237: the package's wording of message 1611 ([`error_messages`]).
    "Error",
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

/// The message of the error action that refuses a feature change without `PERFY_RECONFIGURE="1"` (M4b.10; item
/// 211: the maintenance dialog's Change sets it).
pub const UNRECONFIGURED_CHANGE_MESSAGE: &str = "Perfy's components change only through Modify for Perfy in Settings > Apps (or with PERFY_RECONFIGURE=1 on an administrator's command line), and never together with a repair.";

/// The message of the error action that refuses a removal with the data's deletion while rollback is disabled
/// (486, R475-F2 a).
pub const PURGE_WITHOUT_ROLLBACK_MESSAGE: &str = "Perfy's recorded data cannot be deleted while Windows Installer rollback is turned off by the DisableRollback policy. Remove Perfy without deleting its data, then delete C:\\ProgramData\\Perfy as an administrator, or have the policy cleared first.";

/// The message of the error action that refuses a standard user's component change, repair, removal or data deletion
/// (211c; the removal named since R475-F9, the repair since 735). It acts only where User Account Control is off, where
/// Windows asks nobody for an approval: the way it names is an administrator's account.
pub const STANDARD_USER_CHANGE_MESSAGE: &str = "Changing, repairing or removing Perfy, or deleting its recorded data, needs an administrator. Nothing was changed. Sign in to Windows with an administrator account, open Settings > Apps > Installed apps, find Perfy and choose Modify.";

/// The message of the error action that refuses a removal which adds, keeps or repairs a component (716).
pub const MIXED_REMOVAL_MESSAGE: &str = "Removing Perfy cannot be combined with adding, keeping or repairing a component. Nothing was changed. To remove Perfy, open Settings > Apps > Installed apps, find Perfy and choose Uninstall; to change its components, choose Modify.";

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

/// Every row of the CustomAction table sequenced in InstallExecuteSequence; [`UI_ACTIONS`] are the others.
pub const ACTIONS: [Action; 28] = [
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
    // 732: a rollback without a deferred action of its own: what it undoes is the engine's.
    dll("PerfyServicesRollback", ROLLBACK),
    dll("PerfyPurge", COMMIT),
    dll("PerfyCommit", COMMIT),
    Action {
        name: "SetPerfyConfigure",
        kind: SET_PROPERTY,
        source: "PerfyConfigure",
        target: "v=1;root=[CommonAppDataFolder]Perfy;install=[INSTALLFOLDER];reader=[READER_SID];fresh=[PERFY_START_EMPTY]",
    },
    // Item 211 (D-02): the reader of a double-clicked first install, when no command line gave READER_SID.
    Action {
        name: "SetPerfyReaderFromUi",
        kind: SET_PROPERTY,
        source: "READER_SID",
        target: "[PERFY_UI_READER]",
    },
    // Item 211 (D-03): the pinned folders the hardware sensors service reads, when no command line gave them.
    Action {
        name: "SetPerfyRmsdkDefault",
        kind: SET_PROPERTY,
        source: "RMSDK_DIR",
        target: plan::RMSDK_DIR,
    },
    Action {
        name: "SetPerfyPawnioDefault",
        kind: SET_PROPERTY,
        source: "PAWNIO_DIR",
        target: plan::PAWNIO_DIR,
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
    // 211c (MSI-T25): where User Account Control is off a standard user's maintenance runs elevated; the package
    // refuses its changes.
    Action {
        name: "PerfyRefuseStandardUserChange",
        kind: ERROR_ACTION,
        source: "",
        target: STANDARD_USER_CHANGE_MESSAGE,
    },
    // 716: a removal must remove every feature, whoever runs it.
    Action {
        name: "PerfyRefuseMixedRemoval",
        kind: ERROR_ACTION,
        source: "",
        target: MIXED_REMOVAL_MESSAGE,
    },
    // 486 (R475-F2 a): no commit action runs while rollback is disabled, so the purge would be skipped.
    Action {
        name: "PerfyRefusePurgeWithoutRollback",
        kind: ERROR_ACTION,
        source: "",
        target: PURGE_WITHOUT_ROLLBACK_MESSAGE,
    },
];

/// The user-interface setters (item 211, DEC-194): type 51 only, in InstallUISequence only, client-side, before the
/// dialogs. Their properties choose the dialogs' texts and the check boxes' initial states; `PERFY_UI_READER` is the
/// one that reaches the server (secure), into READER_SID through `SetPerfyReaderFromUi`.
pub const UI_ACTIONS: [Action; 7] = [
    Action {
        name: "SetPerfySensorsFound",
        kind: SET_PROPERTY,
        source: "PERFY_SENSORS_FOUND",
        target: "1",
    },
    Action {
        name: "SetPerfyUiReader",
        kind: SET_PROPERTY,
        source: UI_READER,
        target: "[UserSID]",
    },
    Action {
        name: "SetPerfyUiFrameTiming",
        kind: SET_PROPERTY,
        source: "PERFY_UI_FRAMETIMING",
        target: "1",
    },
    Action {
        name: "SetPerfyUiSensors",
        kind: SET_PROPERTY,
        source: "PERFY_UI_SENSORS",
        target: "1",
    },
    Action {
        name: "SetPerfyChangeFrameTiming",
        kind: SET_PROPERTY,
        source: "PERFY_UI_CHANGE_FRAMETIMING",
        target: "1",
    },
    Action {
        name: "SetPerfyChangeSensors",
        kind: SET_PROPERTY,
        source: "PERFY_UI_CHANGE_SENSORS",
        target: "1",
    },
    // Item 229: the setup dialog's main button reads Upgrade on an upgrade.
    Action {
        name: "SetPerfyUiButton",
        kind: SET_PROPERTY,
        source: UI_BUTTON,
        target: "&Upgrade",
    },
];

/// The property of the setup dialog's main button label (item 229): `&Install` by default, `&Upgrade` on an upgrade.
pub const UI_BUTTON: &str = "PERFY_UI_BUTTON";
/// The labels [`UI_BUTTON`] takes; the text-fit rule measures the widest.
pub const UI_BUTTON_LABELS: [&str; 2] = ["Install", "Upgrade"];

/// The InstallUISequence condition of each user-interface setter. The reader (D-02, DQ-4): the client's UserSID on a
/// first install, for an account that can be a reader, never in an elevated client under Administrator protection
/// (its account is a separate system-managed one) and never when an elevated command line gave READER_SID.
pub fn ui_condition_of(action: &str) -> String {
    match action {
        "SetPerfySensorsFound" => format!("({AMD_CPU} AND {SDK_FOUND}) OR {PAWNIO_PROPERTY}"),
        "SetPerfyUiReader" => format!(
            r##"NOT Installed AND NOT WIX_UPGRADE_DETECTED AND (UserSID << "S-1-5-21-" OR UserSID << "S-1-12-1-") AND (NOT MsiRunningElevated OR (NOT READER_SID AND NOT {APPROVAL_PROPERTY}="#2"))"##
        ),
        "SetPerfyUiFrameTiming" => "(&FrameTiming=3) OR (!FrameTiming=3)".into(),
        // The maintenance dialog's boxes: the installed states.
        "SetPerfyChangeFrameTiming" => "!FrameTiming=3".into(),
        "SetPerfyChangeSensors" => "!Broker=3".into(),
        "SetPerfyUiButton" => "WIX_UPGRADE_DETECTED".into(),
        "SetPerfyUiSensors" => {
            "(&Broker=3) OR (!Broker=3) OR (NOT Installed AND NOT WIX_UPGRADE_DETECTED AND PERFY_SENSORS_FOUND)".into()
        }
        _ => String::new(),
    }
}

/// The one place the properties `RMSDK_DIR` and `PAWNIO_DIR` (M9.12) may appear in the package as a value: the
/// CustomActionData of `PerfyBrokerOn`; beyond it, only their defaults (item 211) set them, to the pinned folders.
pub const RMSDK_SETTER: &str = "v=1;rmsdk=[RMSDK_DIR];pawnio=[PAWNIO_DIR]";
/// The setters of the defaults of [`VALIDATED_PROPERTIES`] (item 211).
pub const FOLDER_DEFAULTS: [&str; 2] = ["SetPerfyRmsdkDefault", "SetPerfyPawnioDefault"];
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
        // 211b L1: only the account the installation runs for (the server's UserSID).
        "SetPerfyReaderFromUi" => format!(
            "NOT Installed AND NOT WIX_UPGRADE_DETECTED AND NOT READER_SID AND {UI_READER} AND {UI_READER}=UserSID"
        ),
        "SetPerfyRmsdkDefault" => format!("NOT REINSTALL AND NOT RMSDK_DIR AND {AMD_CPU}"),
        "SetPerfyPawnioDefault" => format!("NOT REINSTALL AND NOT PAWNIO_DIR AND {PAWNIO_PROPERTY}"),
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
        // 732: every run that deletes a service: a removal (the old product's in an upgrade too), the upgrade
        // itself, the removal of the broker.
        "PerfyServicesRollback" => format!(
            r#"REMOVE~="ALL" OR ({UPGRADE}) OR ((&Broker=2) AND (!Broker=3) AND {reconfigure})"#
        ),
        "PerfyPurge" | "SetPerfyPurge" => format!(r#"{uninstall} AND PERFY_PURGE="1""#),
        // 486 (R475-F2 a): the purge's own condition while rollback is disabled (no commit action runs then,
        // Microsoft Learn, Commit Custom Actions; RollbackDisabled).
        "PerfyRefusePurgeWithoutRollback" => {
            format!(r#"{uninstall} AND PERFY_PURGE="1" AND RollbackDisabled"#)
        }
        "PerfyCommit" => format!("NOT Installed OR ({uninstall}) OR ({reconfigure})"),
        "SetPerfyCommitKeep" => format!("NOT Installed OR ({reconfigure})"),
        // C1-F03: a maintenance run that would remove Core but is not a real uninstall.
        "PerfyRefuseCoreRemoval" => r#"Installed AND NOT REMOVE~="ALL" AND (&Core=2)"#.into(),
        // 211c (MSI-T25): a maintenance run without AdminUser may not change or remove a feature or pass
        // PERFY_RECONFIGURE or PERFY_PURGE. 214 (review L1, I1): any action state that differs from the installed one
        // is a change (local, absent, source, advertised), Core included, so a removal, Core-only included, is
        // refused too; so is a repair (action state 5, scripts/dev/msi-truth-table.ps1). At most 255 characters
        // (ICE03). AdminUser tells a standard user from an administrator only where User Account Control is off;
        // where it is on, the engine sets it in the server for every maintenance of a per-machine product and asks
        // for an administrator itself (MSI-T25, 716). 716 (BC-2935): no run is left out as the old product's removal
        // in an upgrade: a standard user's command line passes UPGRADINGPRODUCTCODE and REMOVE=ALL too, and that
        // removal has AdminUser (MSI-T19, T29).
        "PerfyRefuseStandardUserChange" => concat!(
            "Installed AND NOT AdminUser AND (PERFY_RECONFIGURE OR PERFY_PURGE OR ",
            "(&Core>0 AND &Core<>!Core) OR (&FrameTiming>0 AND &FrameTiming<>!FrameTiming) OR ",
            "(&Broker>0 AND &Broker<>!Broker))"
        )
        .into(),
        // 716: a property evaluated after REMOVE (REINSTALL, ADDSOURCE, ADDDEFAULT, FILEADDLOCAL) overrides REMOVE=ALL
        // for one feature while REMOVE still reads ALL. With UPGRADINGPRODUCTCODE no Perfy action runs either, and
        // where User Account Control is on the engine then asks nobody although AdminUser is set: a standard account
        // installed the broker (MSI-T25 of 0.3.485). A removal, the old product's in an upgrade included, sets every
        // installed feature absent (2; -1 is a feature without an action); any other state is refused for every user.
        "PerfyRefuseMixedRemoval" => concat!(
            r#"Installed AND REMOVE~="ALL" AND ((&Core>0 AND &Core<>2) OR "#,
            "(&FrameTiming>0 AND &FrameTiming<>2) OR (&Broker>0 AND &Broker<>2))"
        )
        .into(),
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

/// The condition of an upgrade in the new package (732). `NOT Installed`: WIX_UPGRADE_DETECTED is secure, so a standard
/// user's maintenance run can pass it, and must not take an upgrade's way.
pub const UPGRADE: &str = "NOT Installed AND WIX_UPGRADE_DETECTED";

/// What follows InstallInitialize without a gap (732). StopServices, then PerfyServicesRollback, then the removal of the
/// old product (and, later, DeleteServices): a rollback runs them in reverse, so that the services exist again, have
/// their settings, and only then start. InstallExecute runs the script so far: RemoveExistingProducts may not follow
/// actions that wrote to it otherwise (error 2613), and StopServices writes to it in a first install too.
pub const FIRST_CHANGES: [&str; 4] = [
    "StopServices",
    "PerfyServicesRollback",
    "InstallExecute",
    "RemoveExistingProducts",
];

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
        // Item 211 (D-05): no ARPNOMODIFY or ARPNOREPAIR, so Settings > Apps offers Modify (the maintenance dialog)
        // and Repair.
        &names(&[
            "ALLUSERS",
            "ARPPRODUCTICON",
            "DefaultUIFont",
            "ErrorDialog",
            "Manufacturer",
            "ProductCode",
            "ProductLanguage",
            "ProductName",
            "ProductVersion",
            "SecureCustomProperties",
            "UpgradeCode",
            // 211b: Restart Manager ends the programs holding Perfy's files that do not close when asked.
            "MSIRMSHUTDOWN",
            // Item 229: the setup dialog's main button label.
            UI_BUTTON,
        ]),
    );
    for (name, want) in [
        ("ALLUSERS", "1"),
        ("MSIRMSHUTDOWN", "1"),
        (UI_BUTTON, "&Install"),
        ("ARPPRODUCTICON", ICON),
        ("DefaultUIFont", UI_FONT),
        ("ErrorDialog", ERROR_DIALOG),
        // Item 211 (DEC-194): the client's reader, and the maintenance dialog's Change and Remove with the data.
        ("SecureCustomProperties", SECURE_PROPERTIES),
    ] {
        let got = p.property(name).unwrap_or_default();
        if got != want {
            out.push(format!("property {name} is {got:?}, not {want:?}"));
        }
    }
    out
}

/// SecureCustomProperties (item 211, DEC-194): the UI reader, the maintenance dialog's PERFY_RECONFIGURE and
/// PERFY_PURGE (MSI-T9 must show that a standard user's maintenance run with them is refused or asks for an
/// administrator's approval), and WiX's two upgrade properties. READER_SID, RMSDK_DIR and PAWNIO_DIR stay out.
pub const SECURE_PROPERTIES: &str = "PERFY_PURGE;PERFY_RECONFIGURE;PERFY_START_EMPTY;PERFY_UI_READER;WIX_DOWNGRADE_DETECTED;WIX_UPGRADE_DETECTED";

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
            "Core/ThirdPartyNotices",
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
        &ACTIONS
            .iter()
            .chain(UI_ACTIONS.iter())
            .map(|a| a.name.to_owned())
            .collect(),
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
        if let Some(a) = ACTIONS
            .iter()
            .chain(UI_ACTIONS.iter())
            .find(|a| a.name == name)
        {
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
            let ui_setter =
                table == "InstallUISequence" && UI_ACTIONS.iter().any(|a| a.name == action);
            if custom.contains(&action) && !ui_setter {
                out.push(format!("custom action {action} is sequenced in {table}"));
            }
        }
    }
    // Item 211: the user-interface setters, each with its condition, after MigrateFeatureStates (the feature
    // states they read) and before the first dialog; the sensors setter after the one that finds the prerequisites.
    let uis = "InstallUISequence";
    let ui_at = |a: &str| sequence(p, uis, a).unwrap_or(-1);
    for a in &UI_ACTIONS {
        match p.find(uis, "Action", a.name) {
            None => out.push(format!("{} is not in {uis}", a.name)),
            Some(row) => {
                let got = p.cell(uis, row, "Condition");
                let want = ui_condition_of(a.name);
                if got != want {
                    out.push(format!("{} runs on {got:?}, not on {want:?}", a.name));
                }
            }
        }
        if !(ui_at("MigrateFeatureStates") < ui_at(a.name) && ui_at(a.name) < ui_at(SETUP_DIALOG)) {
            out.push(format!(
                "{} ({}) is not between MigrateFeatureStates and {SETUP_DIALOG} in {uis}",
                a.name,
                ui_at(a.name)
            ));
        }
        if p.find("InstallExecuteSequence", "Action", a.name).is_some() {
            out.push(format!("{} is sequenced in InstallExecuteSequence", a.name));
        }
    }
    if ui_at("SetPerfySensorsFound") >= ui_at("SetPerfyUiSensors") {
        out.push("SetPerfySensorsFound does not come before SetPerfyUiSensors".into());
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
        "SetPerfyReaderFromUi",
        "SetPerfyRmsdkDefault",
        "SetPerfyPawnioDefault",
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
    between(
        "PerfyRefuseStandardUserChange",
        "CostFinalize",
        "PerfyRefuseUnreconfiguredChange",
    );
    between(
        "PerfyRefuseMixedRemoval",
        "PerfyRefuseStandardUserChange",
        "PerfyRefuseUnreconfiguredChange",
    );
    // 486: before anything changes, so a refused removal changes nothing; R475b-6: after InstallValidate, which may
    // disable rollback itself (too little disk space for the rollback files), so that its RollbackDisabled counts.
    between(
        "PerfyRefusePurgeWithoutRollback",
        "InstallValidate",
        "InstallInitialize",
    );
    for (setter, action) in [
        ("SetPerfyReaderFromUi", "SetPerfyConfigure"),
        ("SetPerfyRmsdkDefault", "SetPerfyBrokerOn"),
        ("SetPerfyPawnioDefault", "SetPerfyBrokerOn"),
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
    for (offset, name) in (1..).zip(FIRST_CHANGES) {
        if at(name) != at("InstallInitialize") + offset {
            out.push(format!(
                "{name} ({}) is not action {offset} after InstallInitialize ({})",
                at(name),
                at("InstallInitialize")
            ));
        }
    }
    for (name, allowed) in [
        ("StopServices", &["", "VersionNT"] as &[&str]),
        ("InstallExecute", &["NOT Installed"]),
        ("RemoveExistingProducts", &[""]),
    ] {
        if let Some(row) = p.find(ies, "Action", name) {
            let got = p.cell(ies, row, "Condition");
            if !allowed.contains(&got.as_str()) {
                out.push(format!("{name} runs on {got:?}, not on {allowed:?}"));
            }
        }
    }
    if p.find(ies, "Action", "InstallExecuteAgain").is_some() {
        out.push(format!("InstallExecuteAgain is in {ies}"));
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
    // The custom actions check and write the same constants (`plan::Expected`, 732).
    let (collector, broker) = (plan::Expected::collector(), plan::Expected::broker());
    for (id, name, start, account, component) in [
        (
            "PerfyService",
            collector.name,
            2,
            collector.account,
            "Collector",
        ),
        (
            "PerfyBrokerService",
            broker.name,
            2,
            broker.account,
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
    let (sid_type, preshutdown) = (plan::SID_TYPE.to_string(), plan::PRESHUTDOWN_MS.to_string());
    let privileges = plan::REQUIRED_PRIVILEGES.join("[~]");
    for (service, component) in [(collector.name, "Collector"), (broker.name, "Broker")] {
        // Event 5 = install and reinstall. 4: failure-actions flag; 5: SID type unrestricted; 6: required
        // privileges; 7: preshutdown timeout in ms.
        for (kind, arg) in [
            (4, "1"),
            (5, sid_type.as_str()),
            (6, privileges.as_str()),
            (7, preshutdown.as_str()),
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
    // #145: both sources take .NET's message file (REG_EXPAND_SZ, every event ID as "%1"); the executables
    // have no message table, so Windows could not format their events.
    let message = format!(
        r"#%%SystemRoot%\{}",
        perfy_win::eventlog::MESSAGE_FILE_IN_WINDOWS
    );
    exact_set(
        &mut out,
        t,
        &got,
        &names(&[
            &format!("2 {event} | - |  | Collector"),
            &format!("2 {event} | EventMessageFile | {message} | Collector"),
            &format!("2 {event} | TypesSupported | #7 | Collector"),
            // The broker's event source (host.rs EVENT_SOURCE), removed with the Broker component.
            &format!("2 {broker_event} | - |  | Broker"),
            &format!("2 {broker_event} | EventMessageFile | {message} | Broker"),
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
            // Item 713: the notices of the works Perfy contains (SHA-256 checked on the payload).
            "ThirdPartyNotices ThirdPartyNotices THIRD-PARTY-NOTICES.txt",
            "PerfyBrokerExe Broker perfy-broker.exe",
            // M8: the bundled PresentMon (pinned SHA-256, checked on the payload) and its MIT licence text.
            "PresentMonExe PresentMon PresentMon-2.6.0-x64.exe",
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
        ROLLBACK_CONDITION,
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
            ROLLBACK_CONDITION,
            "NOT WIX_DOWNGRADE_DETECTED",
            OS_CONDITION,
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
            let first = row.first().map(Field::text).unwrap_or_default();
            for (column, field) in table.columns.iter().zip(row) {
                let Field::Str(text) = field else { continue };
                let lower = text.to_ascii_lowercase();
                // Item 211 (DQ-4): the client's account in two places only, both client-side: the setter of the
                // UI reader (UserSID) and the setup dialog's text that names it (LogonUser). Neither reaches a
                // table that a repair re-applies.
                let ui_reader = name == "CustomAction"
                    && first == "SetPerfyUiReader"
                    && column == "Target"
                    && text == "[UserSID]";
                let reader_text = name == "Control"
                    && first == SETUP_DIALOG
                    && column == "Text"
                    && text == READER_USER_TEXT;
                for bad in FORBIDDEN_TEXT {
                    let allowed =
                        (bad == "[usersid]" && ui_reader) || (bad == "[logonuser]" && reader_text);
                    if lower.contains(bad) && !allowed {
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
            let first = row.first().map(Field::text).unwrap_or_default();
            for (column, field) in table.columns.iter().zip(row) {
                let Field::Str(text) = field else { continue };
                let upper = text.to_ascii_uppercase();
                let Some(property) = VALIDATED_PROPERTIES.iter().find(|p| upper.contains(*p))
                else {
                    continue;
                };
                let setter = name == "CustomAction"
                    && column == "Target"
                    && first == "SetPerfyBrokerOn"
                    && text == RMSDK_SETTER;
                // Item 211: the defaults set the property (Source column) to its pinned folder, on their own condition.
                let default = FOLDER_DEFAULTS.contains(&first.as_str())
                    && ((name == "CustomAction" && column == "Source")
                        || (name == "InstallExecuteSequence"
                            && column == "Condition"
                            && *text == condition_of(&first)));
                if !(setter || default) {
                    out.push(format!(
                        "{name}.{column} {text:?} names {property} outside the validated setter SetPerfyBrokerOn"
                    ));
                }
            }
        }
    }
    out
}

/// The rollback condition (TM-51): no install or change without rollback; item 211 (D-06): a removal still runs.
/// 211b L2: the exception is the removal of an installed Perfy only.
pub const ROLLBACK_CONDITION: &str = r#"NOT RollbackDisabled OR (Installed AND REMOVE~="ALL")"#;

/// The Windows 11 condition: Windows Installer reports VersionNT 603 on Windows 10 and 11, so the build comes from
/// a registry search ([`OS_PROPERTY`]); a missing or non-numeric value fails it.
pub const OS_PROPERTY: &str = "PERFY_OS_BUILD";
/// Item 211 (D-06): `Installed OR`, so an installed Perfy can still be removed.
pub const OS_CONDITION: &str = "Installed OR (VersionNT64 AND PERFY_OS_BUILD >= 22000)";
pub const OS_MESSAGE: &str = "Perfy needs 64-bit Windows 11 (build 22000 or later).";

/// Exactly these read-only searches (item 211 adds the CPU vendor, PawnIO and the Admin Approval Mode type, each
/// setting only its property): the Windows build (M5.242:
/// `CurrentBuildNumber` under `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion`, raw value, 64-bit view),
/// setting only [`OS_PROPERTY`]; and (DEC-79, DEC-114) `Platform.dll` and `Device.dll` in the pinned SDK folder
/// `plan::RMSDK_DIR` (literal path, no subfolder), setting only [`SDK_PROPERTIES`]. AppSearch in both sequences
/// before LaunchConditions, unconditional; the Windows 11 condition says so. No Visual C++ runtime search or
/// condition (DEC-186): the executables carry the VC runtime, and any extra row fails the exact sets.
pub fn prerequisite(p: &Package) -> Vec<String> {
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
            &format!("{OS_PROPERTY} | PerfyOsBuildSearch"),
            &format!("{} | PerfyRmsdkPlatformFile", SDK_PROPERTIES[0]),
            &format!("{} | PerfyRmsdkDeviceFile", SDK_PROPERTIES[1]),
            &format!("{VENDOR_PROPERTY} | PerfyCpuVendorSearch"),
            &format!("{PAWNIO_PROPERTY} | PerfyPawnioFile"),
            &format!("{APPROVAL_PROPERTY} | PerfyAdminApprovalSearch"),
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
            r"PerfyCpuVendorSearch | 2 | HARDWARE\DESCRIPTION\System\CentralProcessor\0 | VendorIdentifier | 18",
            r"PerfyAdminApprovalSearch | 2 | SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System | TypeOfAdminApprovalMode | 18",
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
            "PerfyRmsdkPlatformFile | Platform.dll |  |  |  |  |  |  | ",
            "PerfyRmsdkDeviceFile | Device.dll |  |  |  |  |  |  | ",
            "PerfyPawnioFile | PawnIOLib.dll |  |  |  |  |  |  | ",
        ]),
    );
    let got = rows("DrLocator", &["Signature_", "Parent", "Path", "Depth"]);
    exact_set(
        &mut out,
        "DrLocator",
        &got,
        &names(&[
            &format!("PerfyRmsdkPlatformDir |  | {} | 0", plan::RMSDK_DIR),
            "PerfyRmsdkPlatformFile | PerfyRmsdkPlatformDir |  | ",
            &format!("PerfyRmsdkDeviceDir |  | {} | 0", plan::RMSDK_DIR),
            "PerfyRmsdkDeviceFile | PerfyRmsdkDeviceDir |  | ",
            &format!("PerfyPawnioDir |  | {} | 0", plan::PAWNIO_DIR),
            "PerfyPawnioFile | PerfyPawnioDir |  | ",
        ]),
    );
    // R475b-3: AppSearch also runs in InstallExecuteSequence, as LocalSystem, and a directory search follows links, so
    // no search may read a folder where a user can create a folder or a link (the earlier-data search of 485 read
    // C:\ProgramData\Perfy).
    for row in p.rows("DrLocator") {
        let path = p.cell("DrLocator", row, "Path");
        let lower = path.to_ascii_lowercase();
        if USER_CREATABLE_ROOTS
            .iter()
            .any(|r| lower.starts_with(&r.to_ascii_lowercase()))
        {
            out.push(format!(
                "DrLocator {} searches {path}, where a user can create a folder or a link; AppSearch runs as \
                 LocalSystem in InstallExecuteSequence too",
                p.cell("DrLocator", row, "Signature_")
            ));
        }
    }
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
    out
}

/// The detection properties (DEC-79, DEC-114, DEC-194): read-only searches that only choose the dialogs' texts and the
/// defaults of the optional components. AppSearch and ControlCondition may name them, and only the conditions of
/// [`DETECTION_READERS`] beyond those.
pub const SDK_PROPERTIES: [&str; 2] = ["PERFY_RMSDK_PLATFORM", "PERFY_RMSDK_DEVICE"];
/// The CPU vendor (item 211, D-01): `VendorIdentifier` of processor 0.
pub const VENDOR_PROPERTY: &str = "PERFY_CPU_VENDOR";
/// PawnIO's library in its pinned folder (item 211).
pub const PAWNIO_PROPERTY: &str = "PERFY_PAWNIO";
/// The type of Admin Approval Mode (item 211): `#2` is Administrator protection, under which an elevated window runs
/// as a separate system-managed account.
pub const APPROVAL_PROPERTY: &str = "PERFY_ADMIN_APPROVAL";
/// Every detection property.
pub const DETECTION_PROPERTIES: [&str; 5] = [
    SDK_PROPERTIES[0],
    SDK_PROPERTIES[1],
    VENDOR_PROPERTY,
    PAWNIO_PROPERTY,
    APPROVAL_PROPERTY,
];
/// Folders, as a search path starts, under which a user can create a folder or a link (R475b-3): no AppSearch search
/// may read them.
pub const USER_CREATABLE_ROOTS: [&str; 8] = [
    r"C:\ProgramData",
    r"C:\Users",
    "[CommonAppDataFolder]",
    "[AppDataFolder]",
    "[LocalAppDataFolder]",
    "[TempFolder]",
    "[ProfilesFolder]",
    "[PersonalFolder]",
];
/// The custom actions whose sequence condition may name a detection property (beyond AppSearch and the control
/// conditions): the user-interface setters and the two defaults of the broker's folders.
pub const DETECTION_READERS: [&str; 4] = [
    "SetPerfySensorsFound",
    "SetPerfyUiReader",
    "SetPerfyRmsdkDefault",
    "SetPerfyPawnioDefault",
];
/// The condition of an AMD CPU; every control that names AMD or Ryzen shows only under it (item 211, D-01).
pub const AMD_CPU: &str = r#"PERFY_CPU_VENDOR="AuthenticAMD""#;
/// The detection's result as the dialog's conditions write it.
pub const SDK_FOUND: &str = "PERFY_RMSDK_PLATFORM AND PERFY_RMSDK_DEVICE";
/// AMD's download page of the Ryzen Master Monitoring SDK (README), the one web address the package may name.
pub const SDK_PAGE: &str = "https://www.amd.com/en/developer/ryzen-master-monitoring-sdk.html";
/// The first-install and upgrade dialog, with the one Hyperlink control.
pub const SETUP_DIALOG: &str = "PerfySetupDlg";
/// The maintenance dialog (Modify in Settings > Apps): Change, Repair, Remove (item 211, D-05).
pub const MAINTENANCE_DIALOG: &str = "PerfyMaintenanceDlg";
pub const SDK_LINK_CONTROL: &str = "Download";
/// The control that shows the address as plain text (it opens nothing).
pub const SDK_ADDRESS_CONTROL: &str = "DownloadAddress";
/// The text that names the reader account: the one control text with `[LogonUser]` (DQ-4).
pub const READER_USER_CONTROL: &str = "ReaderUser";
pub const READER_USER_TEXT: &str = "Perfy's recorded data will be readable by this Windows account: [LogonUser], and by \
                                    administrators. Install asks Windows for administrator approval.";
/// The client-only property of the reader (item 211, D-02): the user who started a double-clicked setup.
pub const UI_READER: &str = "PERFY_UI_READER";
/// The default text style (`DefaultUIFont`) and the engine's message dialog (`ErrorDialog`).
pub const UI_FONT: &str = "PerfyFont";
pub const ERROR_DIALOG: &str = "PerfyErrorDlg";
/// The error dialog's push buttons; the engine creates only those a message needs.
pub const ERROR_BUTTONS: [&str; 7] = ["A", "C", "I", "N", "O", "R", "Y"];
/// The Restart Manager dialog (item 207, R13-F01): the engine shows it instead of FilesInUse in a full-UI run.
pub const RM_DIALOG: &str = "MsiRMFilesInUse";
/// Its button that asks Windows Installer to close the listed applications through Restart Manager.
pub const RM_CLOSE_CONTROL: &str = "Close";
/// The control event on [`RM_DIALOG`] / [`RM_CLOSE_CONTROL`] that closes the listed applications.
pub const RM_EVENT: &str = "RMShutdownAndRestart";
/// The dialogs whose list the engine fills with the applications that hold files (property FileInUseProcess).
pub const FILES_IN_USE_DIALOGS: [&str; 2] = ["FilesInUse", RM_DIALOG];
/// Every dialog of the package.
pub const DIALOGS: [&str; 9] = [
    SETUP_DIALOG,
    MAINTENANCE_DIALOG,
    "PerfyProgressDlg",
    "PerfyExitDlg",
    "PerfyUserExitDlg",
    "PerfyFatalErrorDlg",
    ERROR_DIALOG,
    "FilesInUse",
    RM_DIALOG,
];
/// The control types the dialogs may use: no edit field, radio group, combo box, selection tree or folder browser.
/// The check boxes bind only [`CHECK_BOXES`].
pub const CONTROL_TYPES: [&str; 7] = [
    "Text",
    "PushButton",
    "Line",
    "ProgressBar",
    "ListBox",
    "Hyperlink",
    "CheckBox",
];
/// The check boxes, "dialog/control | property", and the CheckBox table (property | value): the optional
/// components on the setup and maintenance dialogs, and the deletion of the data with Remove (item 211).
pub const CHECK_BOXES: [&str; 6] = [
    "PerfySetupDlg/FrameTiming | PERFY_UI_FRAMETIMING",
    "PerfySetupDlg/Sensors | PERFY_UI_SENSORS",
    "PerfyMaintenanceDlg/FrameTiming | PERFY_UI_CHANGE_FRAMETIMING",
    "PerfyMaintenanceDlg/Sensors | PERFY_UI_CHANGE_SENSORS",
    "PerfyMaintenanceDlg/Purge | PERFY_PURGE",
    // 485: Start empty, shown on a first install over an earlier installation's data.
    "PerfySetupDlg/StartEmpty | PERFY_START_EMPTY",
];
pub const CHECK_BOX_VALUES: [&str; 6] = [
    "PERFY_PURGE | 1",
    "PERFY_UI_CHANGE_FRAMETIMING | 1",
    "PERFY_UI_CHANGE_SENSORS | 1",
    "PERFY_UI_FRAMETIMING | 1",
    "PERFY_UI_SENSORS | 1",
    "PERFY_START_EMPTY | 1",
];
/// The properties whose names a condition of Install may not hold: a detection or an optional component never
/// decides whether Perfy can be installed (item 211, rule of 2026-11-10).
pub const OPTIONAL_PROPERTIES: [&str; 9] = [
    SDK_PROPERTIES[0],
    SDK_PROPERTIES[1],
    VENDOR_PROPERTY,
    PAWNIO_PROPERTY,
    "PERFY_SENSORS_FOUND",
    "PERFY_UI_SENSORS",
    "PERFY_UI_FRAMETIMING",
    "PERFY_PURGE",
    "PERFY_START_EMPTY",
];
/// Words that are developer jargon in a dialog, a title or a launch-condition message (D-10): property names,
/// repository paths, msiexec and the staged flow.
pub const JARGON: [&str; 6] = [
    "READER_SID",
    "PERFY_",
    "docs\\",
    "msiexec",
    "staged",
    "Broker feature",
];

/// The Hyperlink control's text: the fixed address, literal (no property, so no run can change it).
pub fn sdk_link() -> String {
    format!(
        r#"<a href="{SDK_PAGE}">Download page: open AMD's Ryzen Master Monitoring SDK page in your browser</a>"#
    )
}

/// A Show/Hide or Enable/Disable pair of `control` on `dialog`: the second condition is the negation of the first.
fn pair(
    out: &mut Vec<String>,
    dialog: &str,
    control: &str,
    on: (&str, &str),
    condition: &str,
    off: &str,
) {
    out.push(format!("{dialog} | {control} | {} | {condition}", on.0));
    out.push(format!("{dialog} | {control} | {} | {off}", on.1));
}

/// The ControlCondition table (DEC-79, DEC-114, DEC-115, DEC-194). Setup dialog: the title of a first install or an
/// upgrade; the hardware sensors box when a prerequisite is found or the broker is kept; what was found; the AMD
/// texts and the link on an AMD CPU only (the link also hidden when the user-interface process is elevated); one
/// reader text; Install enabled for the signed-in user (`PERFY_UI_READER`), for a reader given by an elevated
/// command line, or for an upgrade of an installed Perfy opened from any folder (architecture.md §7.5). Maintenance
/// dialog: the hardware sensors box when a prerequisite is found or the broker is installed. Exit dialog: one text for
/// what was done.
pub fn control_conditions() -> BTreeSet<String> {
    let s = SETUP_DIALOG;
    let show = ("Show", "Hide");
    let mut out = Vec::new();
    let upgrade = "WIX_UPGRADE_DETECTED";
    pair(
        &mut out,
        s,
        "TitleInstall",
        show,
        &format!("NOT {upgrade}"),
        upgrade,
    );
    pair(
        &mut out,
        s,
        "TitleUpgrade",
        show,
        upgrade,
        &format!("NOT {upgrade}"),
    );
    let sensors = "PERFY_SENSORS_FOUND OR (&Broker=3)";
    pair(
        &mut out,
        s,
        "Sensors",
        show,
        sensors,
        &format!("NOT ({sensors})"),
    );
    let amd_found = format!("{AMD_CPU} AND {SDK_FOUND}");
    pair(
        &mut out,
        s,
        "SensorsAmd",
        show,
        &amd_found,
        &format!("NOT ({amd_found})"),
    );
    pair(
        &mut out,
        s,
        "SensorsPawnio",
        show,
        PAWNIO_PROPERTY,
        &format!("NOT {PAWNIO_PROPERTY}"),
    );
    let amd_missing = format!("{AMD_CPU} AND NOT ({SDK_FOUND})");
    let not_amd_missing = format!("NOT {AMD_CPU} OR ({SDK_FOUND})");
    pair(
        &mut out,
        s,
        "AmdMissing",
        show,
        &amd_missing,
        &not_amd_missing,
    );
    // 216: the address is shown in place of the link (same place), when an elevated window hides the link.
    pair(
        &mut out,
        s,
        SDK_ADDRESS_CONTROL,
        show,
        &format!("{amd_missing} AND MsiRunningElevated"),
        &format!("{not_amd_missing} OR NOT MsiRunningElevated"),
    );
    pair(
        &mut out,
        s,
        SDK_LINK_CONTROL,
        show,
        &format!("{amd_missing} AND NOT MsiRunningElevated"),
        &format!("{not_amd_missing} OR MsiRunningElevated"),
    );
    // 211b L1: the account is named only in a non-elevated client; an elevated one says "the account that opened
    // this setup window".
    pair(
        &mut out,
        s,
        READER_USER_CONTROL,
        show,
        &format!("NOT {upgrade} AND {UI_READER} AND NOT MsiRunningElevated"),
        &format!("{upgrade} OR NOT {UI_READER} OR MsiRunningElevated"),
    );
    pair(
        &mut out,
        s,
        "ReaderElevated",
        show,
        &format!("NOT {upgrade} AND {UI_READER} AND MsiRunningElevated"),
        &format!("{upgrade} OR NOT {UI_READER} OR NOT MsiRunningElevated"),
    );
    pair(
        &mut out,
        s,
        "ReaderGiven",
        show,
        &format!("NOT {upgrade} AND NOT {UI_READER} AND READER_SID AND MsiRunningElevated"),
        &format!("{upgrade} OR {UI_READER} OR NOT READER_SID OR NOT MsiRunningElevated"),
    );
    pair(
        &mut out,
        s,
        "ReaderUnknown",
        show,
        &format!("NOT {upgrade} AND NOT {UI_READER} AND NOT READER_SID AND MsiRunningElevated"),
        &format!("{upgrade} OR {UI_READER} OR READER_SID OR NOT MsiRunningElevated"),
    );
    pair(
        &mut out,
        s,
        "ReaderUnsupported",
        show,
        &format!("NOT {upgrade} AND NOT {UI_READER} AND NOT MsiRunningElevated"),
        &format!("{upgrade} OR {UI_READER} OR MsiRunningElevated"),
    );
    pair(
        &mut out,
        s,
        "UpgradeText",
        show,
        upgrade,
        &format!("NOT {upgrade}"),
    );
    let install = format!("{UI_READER} OR (READER_SID AND MsiRunningElevated) OR {upgrade}");
    pair(
        &mut out,
        s,
        "Install",
        ("Enable", "Disable"),
        &install,
        &format!("NOT ({install})"),
    );
    // 211b: the Restart Manager dialog's second showing (a close that failed) says so and offers Exit only.
    for (control, condition, off) in [
        ("Text", "NOT PERFY_RM_TRIED", "PERFY_RM_TRIED"),
        ("Failed", "PERFY_RM_TRIED", "NOT PERFY_RM_TRIED"),
        (RM_CLOSE_CONTROL, "NOT PERFY_RM_TRIED", "PERFY_RM_TRIED"),
    ] {
        pair(&mut out, RM_DIALOG, control, show, condition, off);
    }
    // 211c: in a client whose user is not an administrator, the maintenance page says how to change components
    // and disables what the package would refuse.
    let m = MAINTENANCE_DIALOG;
    pair(&mut out, m, "Intro", show, "AdminUser", "NOT AdminUser");
    pair(&mut out, m, "IntroUser", show, "NOT AdminUser", "AdminUser");
    // R475-F9: Remove too, and 735: Repair, which the package refuses for that user as well.
    for control in [
        "FrameTiming",
        "Sensors",
        "Change",
        "Repair",
        "Purge",
        "Remove",
    ] {
        pair(
            &mut out,
            m,
            control,
            ("Enable", "Disable"),
            "AdminUser",
            "NOT AdminUser",
        );
    }
    // 485 (R475-F6): on a first install, what Install does with an earlier installation's data and the box that
    // sets it aside instead; R475b-3: on every first install, since no search looks for that data.
    let first = format!("NOT {upgrade}");
    for control in ["EarlierData", "StartEmpty"] {
        pair(&mut out, s, control, show, &first, upgrade);
    }
    let kept = "PERFY_SENSORS_FOUND OR (!Broker=3)";
    pair(
        &mut out,
        MAINTENANCE_DIALOG,
        "Sensors",
        show,
        kept,
        &format!("NOT ({kept})"),
    );
    let e = "PerfyExitDlg";
    pair(
        &mut out,
        e,
        "DoneInstalled",
        show,
        &format!("NOT Installed AND NOT {upgrade}"),
        &format!("Installed OR {upgrade}"),
    );
    pair(
        &mut out,
        e,
        "DoneUpgraded",
        show,
        &format!("NOT Installed AND {upgrade}"),
        &format!("Installed OR NOT {upgrade}"),
    );
    for (control, action) in [("DoneChanged", "change"), ("DoneRepaired", "repair")] {
        pair(
            &mut out,
            e,
            control,
            show,
            &format!(r#"Installed AND PERFY_UI_ACTION="{action}""#),
            &format!(r#"NOT Installed OR NOT PERFY_UI_ACTION="{action}""#),
        );
    }
    let removed = r#"(PERFY_UI_ACTION="remove" OR REMOVE~="ALL")"#;
    pair(
        &mut out,
        e,
        "DoneRemoved",
        show,
        &format!("Installed AND {removed} AND NOT PERFY_PURGE"),
        &format!("NOT Installed OR NOT {removed} OR PERFY_PURGE"),
    );
    pair(
        &mut out,
        e,
        "DoneRemovedAll",
        show,
        &format!("Installed AND {removed} AND PERFY_PURGE"),
        &format!("NOT Installed OR NOT {removed} OR NOT PERFY_PURGE"),
    );
    pair(
        &mut out,
        e,
        "DoneOther",
        show,
        r#"Installed AND NOT PERFY_UI_ACTION AND NOT REMOVE~="ALL""#,
        r#"NOT Installed OR PERFY_UI_ACTION OR REMOVE~="ALL""#,
    );
    out.into_iter().collect()
}

/// The ControlEvent table, "dialog | control | event | argument | condition | ordering". Every event ends a dialog
/// or is one of these: on the setup dialog's Install, the feature states of FrameTiming and Broker from the two check
/// boxes (Broker only while its box is shown); on the maintenance dialog's Change, the same against the installed
/// states, then PERFY_RECONFIGURE (the custom actions of a feature change need it) and PERFY_UI_ACTION; on Repair,
/// ReinstallMode and Reinstall ALL; on Remove, the property REMOVE set to ALL (733); the Restart Manager dialog's
/// Close and continue sets PERFY_RM_TRIED (211b) and asks for the shutdown (argument 0, as the engine's documentation
/// and WiX's own dialog). Every button with several events orders them, EndDialog last: the engine applies events
/// in their Ordering, and one published after EndDialog is lost.
pub const CONTROL_EVENTS: [&str; 39] = [
    "PerfySetupDlg | Install | AddLocal | FrameTiming | PERFY_UI_FRAMETIMING | 1",
    "PerfySetupDlg | Install | Remove | FrameTiming | NOT PERFY_UI_FRAMETIMING | 2",
    "PerfySetupDlg | Install | AddLocal | Broker | PERFY_UI_SENSORS AND (PERFY_SENSORS_FOUND OR (&Broker=3)) | 3",
    "PerfySetupDlg | Install | Remove | Broker | NOT PERFY_UI_SENSORS | 4",
    "PerfySetupDlg | Install | EndDialog | Return | 1 | 5",
    "PerfySetupDlg | Cancel | EndDialog | Exit | 1 | 1",
    "PerfyMaintenanceDlg | Change | AddLocal | FrameTiming | PERFY_UI_CHANGE_FRAMETIMING AND NOT (!FrameTiming=3) | 1",
    "PerfyMaintenanceDlg | Change | Remove | FrameTiming | NOT PERFY_UI_CHANGE_FRAMETIMING AND (!FrameTiming=3) | 2",
    "PerfyMaintenanceDlg | Change | AddLocal | Broker | PERFY_UI_CHANGE_SENSORS AND PERFY_SENSORS_FOUND AND NOT (!Broker=3) | 3",
    "PerfyMaintenanceDlg | Change | Remove | Broker | NOT PERFY_UI_CHANGE_SENSORS AND (!Broker=3) | 4",
    "PerfyMaintenanceDlg | Change | [PERFY_RECONFIGURE] | 1 | 1 | 5",
    "PerfyMaintenanceDlg | Change | [PERFY_UI_ACTION] | change | 1 | 6",
    "PerfyMaintenanceDlg | Change | EndDialog | Return | 1 | 7",
    "PerfyMaintenanceDlg | Repair | ReinstallMode | amus | 1 | 1",
    "PerfyMaintenanceDlg | Repair | Reinstall | ALL | 1 | 2",
    "PerfyMaintenanceDlg | Repair | [PERFY_UI_ACTION] | repair | 1 | 3",
    "PerfyMaintenanceDlg | Repair | EndDialog | Return | 1 | 4",
    "PerfyMaintenanceDlg | Remove | [REMOVE] | ALL | 1 | 1",
    "PerfyMaintenanceDlg | Remove | [PERFY_UI_ACTION] | remove | 1 | 2",
    "PerfyMaintenanceDlg | Remove | EndDialog | Return | 1 | 3",
    "PerfyMaintenanceDlg | Cancel | EndDialog | Exit | 1 | 1",
    "PerfyProgressDlg | Cancel | EndDialog | Exit | 1 | 1",
    "PerfyExitDlg | Finish | EndDialog | Return | 1 | 1",
    "PerfyUserExitDlg | Finish | EndDialog | Exit | 1 | 1",
    "PerfyFatalErrorDlg | Finish | EndDialog | Exit | 1 | 1",
    "PerfyErrorDlg | A | EndDialog | ErrorAbort | 1 | 1",
    "PerfyErrorDlg | C | EndDialog | ErrorCancel | 1 | 1",
    "PerfyErrorDlg | I | EndDialog | ErrorIgnore | 1 | 1",
    "PerfyErrorDlg | N | EndDialog | ErrorNo | 1 | 1",
    "PerfyErrorDlg | O | EndDialog | ErrorOk | 1 | 1",
    "PerfyErrorDlg | R | EndDialog | ErrorRetry | 1 | 1",
    "PerfyErrorDlg | Y | EndDialog | ErrorYes | 1 | 1",
    "FilesInUse | Retry | EndDialog | Retry | 1 | 1",
    "FilesInUse | Ignore | EndDialog | Ignore | 1 | 1",
    "FilesInUse | Exit | EndDialog | Exit | 1 | 1",
    "MsiRMFilesInUse | Close | [PERFY_RM_TRIED] | 1 | 1 | 1",
    "MsiRMFilesInUse | Close | RMShutdownAndRestart | 0 | 1 | 2",
    "MsiRMFilesInUse | Close | EndDialog | Return | 1 | 3",
    "MsiRMFilesInUse | Exit | EndDialog | Exit | 1 | 1",
];

/// Where the dialogs are sequenced: the setup dialog in a full-UI first install or major upgrade, the maintenance
/// dialog in a full-UI maintenance run that names no change on its command line (Modify in Settings > Apps, or the
/// installed package opened again), the progress dialog before ExecuteAction, the exit dialogs on success (-1),
/// cancel (-2) and error (-3); the same without the first two in AdminUISequence; no dialog in an execute sequence.
pub const DIALOG_SEQUENCES: [&str; 10] = [
    "InstallUISequence | PerfySetupDlg | NOT Installed | 1297",
    "InstallUISequence | PerfyMaintenanceDlg | Installed AND NOT REMOVE AND NOT REINSTALL AND NOT ADDLOCAL | 1298",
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

/// DEC-79, DEC-114, DEC-194: the setup dialogs open AMD's page through the one Hyperlink control and change only
/// what the user chooses. The dialog set is exact; controls are of [`CONTROL_TYPES`] and bind no property but the
/// engine's FileInUseProcess list (FilesInUse, MsiRMFilesInUse) and the [`CHECK_BOXES`]; the only link is
/// [`sdk_link`] on the setup dialog (another web address, `href`, or a property in the link is refused); the control
/// events are exactly [`CONTROL_EVENTS`], and a button with several orders them with EndDialog last; the control
/// conditions are [`control_conditions`]; the EventMapping rows are the progress dialog's two; the ListBox table is
/// empty; the dialogs are sequenced as [`DIALOG_SEQUENCES`] and in no execute sequence; the detection properties
/// appear only in AppSearch, ControlCondition and the sequence conditions of [`DETECTION_READERS`].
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
    let mut boxes = BTreeSet::new();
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
        let engine_list = FILES_IN_USE_DIALOGS.contains(&dialog.as_str())
            && kind == "ListBox"
            && property == "FileInUseProcess";
        if kind == "CheckBox" {
            boxes.insert(format!("{dialog}/{control} | {property}"));
        } else if !property.is_empty() && !engine_list {
            out.push(format!(
                "control {dialog}/{control} binds the property {property}"
            ));
        }
        if kind == "ListBox" && !engine_list {
            out.push(format!(
                "control {dialog}/{control} is a list other than the files-in-use dialogs'"
            ));
        }
        let is_link = dialog == SETUP_DIALOG && control == SDK_LINK_CONTROL && kind == "Hyperlink";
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
        let address = dialog == SETUP_DIALOG && control == SDK_ADDRESS_CONTROL && text == SDK_PAGE;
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
    exact_set(&mut out, "check box", &boxes, &names(&CHECK_BOXES));
    exact_set(
        &mut out,
        "CheckBox",
        &joined(p, "CheckBox", &["Property", "Value"]),
        &names(&CHECK_BOX_VALUES),
    );
    let t = "ControlEvent";
    exact_set(
        &mut out,
        t,
        &joined(
            p,
            t,
            &[
                "Dialog_",
                "Control_",
                "Event",
                "Argument",
                "Condition",
                "Ordering",
            ],
        ),
        &names(&CONTROL_EVENTS),
    );
    // Item 207: Restart Manager's shutdown on its Close and continue button only.
    for row in p.rows(t) {
        let button = control_of(p, t, row);
        // 733: this event sends the name of every feature, never the word ALL.
        if p.cell(t, row, "Event") == "Remove" && p.cell(t, row, "Argument") == "ALL" {
            out.push(format!(
                "control event Remove of {button} with ALL names the features (REMOVE=Broker,FrameTiming,Core), which \
                 is no removal of Perfy to the conditions on REMOVE~=\"ALL\": set the property REMOVE to ALL"
            ));
        }
        if p.cell(t, row, "Event") == RM_EVENT
            && button != format!("{RM_DIALOG}/{RM_CLOSE_CONTROL}")
        {
            out.push(format!(
                "control event {RM_EVENT} of {button} is not on {RM_DIALOG}/{RM_CLOSE_CONTROL}"
            ));
        }
    }
    // Item 211: no detection or optional component decides whether Install is enabled.
    for row in p.rows("ControlCondition") {
        let c = p.cell("ControlCondition", row, "Condition");
        if p.cell("ControlCondition", row, "Dialog_") == SETUP_DIALOG
            && p.cell("ControlCondition", row, "Control_") == "Install"
            && let Some(o) = OPTIONAL_PROPERTIES.iter().find(|o| c.contains(*o))
        {
            out.push(format!(
                "Install's condition {c:?} names the optional component property {o}"
            ));
        }
    }
    // Review L5 (item 207), item 211: a button with several events orders each of them, EndDialog last; the engine's
    // order of rows without an Ordering is not documented, and an event published after EndDialog is lost.
    let mut buttons: BTreeSet<String> = BTreeSet::new();
    for row in p.rows(t) {
        buttons.insert(control_of(p, t, row));
    }
    for button in buttons {
        let rows: Vec<&Vec<Field>> = p
            .rows(t)
            .iter()
            .filter(|r| control_of(p, t, r) == button)
            .collect();
        if rows.len() < 2 {
            continue;
        }
        let mut end = None;
        let mut others = Vec::new();
        for r in &rows {
            let event = p.cell(t, r, "Event");
            match p.int(t, r, "Ordering") {
                None => out.push(format!("{button} publishes {event} without an Ordering")),
                Some(o) if event == "EndDialog" => end = Some(o),
                Some(o) => others.push((event, o)),
            }
        }
        if let Some(end) = end {
            for (event, o) in others {
                if o >= end {
                    out.push(format!(
                        "{button} publishes {event} (ordering {o}) after EndDialog (ordering {end})"
                    ));
                }
            }
        }
    }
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
            let action = row.first().map(Field::text).unwrap_or_default();
            for (column, field) in table.columns.iter().zip(row) {
                let Field::Str(text) = field else { continue };
                let upper = text.to_ascii_uppercase();
                let Some(property) = DETECTION_PROPERTIES.iter().find(|p| upper.contains(*p))
                else {
                    continue;
                };
                let reader = ["InstallUISequence", "InstallExecuteSequence"]
                    .contains(&name.as_str())
                    && column == "Condition"
                    && DETECTION_READERS.contains(&action.as_str());
                if !reader {
                    out.push(format!(
                        "{name}.{column} {text:?} names the detection property {property}, which may only choose the dialogs' texts and the components' defaults"
                    ));
                }
            }
        }
    }
    out
}

/// Whether a control text names AMD or Ryzen: one of its words (letters and digits) is `amd` or starts with
/// `ryzen`, compared without case ("ProgramData" holds the letters but names nothing).
fn names_amd(text: &str) -> bool {
    text.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| w == "amd" || w.starts_with("ryzen"))
}

/// Item 211 (D-01): every control that names AMD or Ryzen (its text, the link's address included) is hidden at
/// first and shown only on an AMD CPU: its Show condition requires [`AMD_CPU`] as a conjunct and its Hide condition
/// holds whenever the CPU is not AMD's.
pub fn vendor_texts(p: &Package) -> Vec<String> {
    let mut out = Vec::new();
    let t = "Control";
    for row in p.rows(t) {
        let text = p.cell(t, row, "Text").to_ascii_lowercase();
        if !names_amd(&text) {
            continue;
        }
        let dialog = p.cell(t, row, "Dialog_");
        let control = p.cell(t, row, "Control");
        if p.int(t, row, "Attributes").unwrap_or(1) & 1 != 0 {
            out.push(format!(
                "control {dialog}/{control} names AMD and is visible without a vendor condition"
            ));
        }
        let condition = |action: &str| {
            p.rows("ControlCondition")
                .iter()
                .find(|r| {
                    p.cell("ControlCondition", r, "Dialog_") == dialog
                        && p.cell("ControlCondition", r, "Control_") == control
                        && p.cell("ControlCondition", r, "Action") == action
                })
                .map(|r| p.cell("ControlCondition", r, "Condition"))
        };
        let shows_on_amd_only = condition("Show")
            .is_some_and(|c| c.starts_with(&format!("{AMD_CPU} AND ")) || c == AMD_CPU);
        let hides_elsewhere = condition("Hide").is_some_and(|c| {
            c.starts_with(&format!("NOT {AMD_CPU} OR ")) || c == format!("NOT {AMD_CPU}")
        }) || condition("Hide")
            .is_some_and(|c| c.starts_with(&format!("NOT ({AMD_CPU} AND ")));
        if !(shows_on_amd_only && hides_elsewhere) {
            out.push(format!(
                "control {dialog}/{control} names AMD but does not show on an AMD CPU only ({AMD_CPU})"
            ));
        }
    }
    out
}

/// Item 211 (D-10): no developer jargon in what the user reads: control texts, dialog titles, launch-condition
/// messages ([`JARGON`]; the words compared without case, the property names with it).
pub fn wording(p: &Package) -> Vec<String> {
    let mut out = Vec::new();
    let mut check = |place: String, text: String| {
        let lower = text.to_ascii_lowercase();
        for word in JARGON {
            let found = if word.bytes().any(|b| b.is_ascii_lowercase()) {
                lower.contains(&word.to_ascii_lowercase())
            } else {
                text.contains(word)
            };
            if found {
                out.push(format!(
                    "{place} {text:?} holds the developer term {word:?}"
                ));
            }
        }
    };
    for row in p.rows("Control") {
        // Item 229: the main button's label property is checked as the labels it shows.
        let text = p.cell("Control", row, "Text");
        let text = if text == format!("[{UI_BUTTON}]") {
            UI_BUTTON_LABELS.join(" ")
        } else {
            text
        };
        check(
            format!(
                "control {}/{}",
                p.cell("Control", row, "Dialog_"),
                p.cell("Control", row, "Control")
            ),
            text,
        );
    }
    for row in p.rows("Dialog") {
        check(
            format!("dialog {}", p.cell("Dialog", row, "Dialog")),
            p.cell("Dialog", row, "Title"),
        );
    }
    for row in p.rows("LaunchCondition") {
        check(
            format!(
                "launch condition {}",
                p.cell("LaunchCondition", row, "Condition")
            ),
            p.cell("LaunchCondition", row, "Description"),
        );
    }
    for row in p.rows("Error") {
        check(
            format!("error message {}", p.cell("Error", row, "Error")),
            p.cell("Error", row, "Message"),
        );
    }
    out
}

/// Item 211 (D-06): a launch condition never blocks the removal of an installed Perfy: every one but `Privileged`
/// (uninstalling a per-machine product needs it too) and the downgrade refusal (it concerns the new product) holds
/// for an installed product or a removal.
pub fn launch_conditions(p: &Package) -> Vec<String> {
    let mut out = Vec::new();
    for row in p.rows("LaunchCondition") {
        let c = p.cell("LaunchCondition", row, "Condition");
        if c == "Privileged" || c == "NOT WIX_DOWNGRADE_DETECTED" {
            continue;
        }
        if !(c.starts_with("Installed OR ") || c.ends_with(r#" OR (Installed AND REMOVE~="ALL")"#))
        {
            out.push(format!(
                "launch condition {c} also applies to the removal of an installed Perfy"
            ));
        }
    }
    // 211b L2: each condition with its reviewed message.
    exact_set(
        &mut out,
        "launch condition text",
        &joined(p, "LaunchCondition", &["Condition", "Description"]),
        &LAUNCH_TEXTS
            .iter()
            .map(|(c, d)| format!("{c} | {d}"))
            .collect(),
    );
    out
}

/// The launch conditions and their messages (211b L2), exactly: what a refused user reads.
pub const LAUNCH_TEXTS: [(&str, &str); 4] = [
    ("Privileged", "Perfy must be installed by an administrator."),
    (
        ROLLBACK_CONDITION,
        "Windows Installer rollback is turned off by the DisableRollback policy. Perfy is not installed or changed \
         while it is off; ask the PC's administrator to clear the policy.",
    ),
    (
        "NOT WIX_DOWNGRADE_DETECTED",
        "A newer version of Perfy is already installed.",
    ),
    (OS_CONDITION, OS_MESSAGE),
];

/// Item 237: the one message the package words itself, 1611 ("unable to automatically close all requested
/// applications"). Under Administrator protection the elevated installer runs as another account, whose Restart
/// Manager refuses the user's programs (event 10010) while the user's own closes them, so the engine reports a
/// failure although nothing is left open (seen with 0.2.1 and 0.2.2).
pub const ERROR_MESSAGES: [(i32, &str); 1] = [(
    1611,
    "Some programs could not be closed. Click OK to continue: Windows may replace some of Perfy's files only at the \
     next restart. Click Cancel to stop setup and keep the installed version.",
)];

/// Item 237: the Error table holds exactly [`ERROR_MESSAGES`]; every other message stays the engine's own.
pub fn error_messages(p: &Package) -> Vec<String> {
    let mut out = Vec::new();
    exact_set(
        &mut out,
        "Error message",
        &joined(p, "Error", &["Error", "Message"]),
        &ERROR_MESSAGES
            .iter()
            .map(|(n, m)| format!("{n} | {m}"))
            .collect(),
    );
    out
}

/// Item 211 (D-02): `PERFY_UI_READER`, the one secure property that carries an account, is set only by
/// `SetPerfyUiReader` (from the client's UserSID) and read only by `SetPerfyReaderFromUi` (into READER_SID when no
/// command line gave one), the control conditions of the setup dialog and SecureCustomProperties: no other setter,
/// CustomActionData, table row or condition names it.
pub fn ui_reader(p: &Package) -> Vec<String> {
    let mut out = Vec::new();
    for (name, table) in &p.tables {
        if name == "_Validation" {
            continue;
        }
        for row in &table.rows {
            let first = row.first().map(Field::text).unwrap_or_default();
            for (column, field) in table.columns.iter().zip(row) {
                let Field::Str(text) = field else { continue };
                if !text.to_ascii_uppercase().contains(UI_READER) {
                    continue;
                }
                let allowed = match name.as_str() {
                    "CustomAction" => {
                        (first == "SetPerfyUiReader" && column == "Source" && text == UI_READER)
                            || (first == "SetPerfyReaderFromUi"
                                && column == "Target"
                                && text == "[PERFY_UI_READER]")
                    }
                    "InstallUISequence" => first == "SetPerfyUiReader" && column == "Condition",
                    "InstallExecuteSequence" => {
                        first == "SetPerfyReaderFromUi" && column == "Condition"
                    }
                    "ControlCondition" => first == SETUP_DIALOG,
                    "Property" => first == "SecureCustomProperties",
                    _ => false,
                };
                if !allowed {
                    out.push(format!(
                        "{name}.{column} {text:?} names {UI_READER} outside its setter, its copy into READER_SID and the setup dialog"
                    ));
                }
            }
        }
    }
    out
}

/// One scenario of [`scenarios`]: a first install or an upgrade on a machine, the state of the user-interface
/// sequence after the package's own setters ran.
fn scenario_state(p: &Package, properties: &[(&str, &str)]) -> Result<cond::State, String> {
    let mut state = cond::State::default();
    for (k, v) in properties {
        state.set(k, v);
    }
    state.action.insert("FrameTiming".into(), 3);
    let mut setters: Vec<(i32, String, String, String)> = Vec::new();
    for a in &UI_ACTIONS {
        let row = p
            .find("InstallUISequence", "Action", a.name)
            .ok_or_else(|| format!("{} is not in InstallUISequence", a.name))?;
        let at = p.int("InstallUISequence", row, "Sequence").unwrap_or(-1);
        let condition = p.cell("InstallUISequence", row, "Condition");
        let target = match p.find("CustomAction", "Action", a.name) {
            Some(r) => p.cell("CustomAction", r, "Target"),
            None => a.target.to_owned(),
        };
        setters.push((at, a.source.to_owned(), condition, target));
    }
    setters.sort();
    for (_, property, condition, target) in setters {
        if cond::eval(&condition, &state)? {
            // The setters' values: a literal, or one property in brackets.
            let value = match target.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
                Some(name) => state.properties.get(name).cloned().unwrap_or_default(),
                None => target,
            };
            state.set(&property, &value);
        }
    }
    Ok(state)
}

/// The value of a Show/Hide or Enable/Disable pair in `state`: `Some(true)` for Show or Enable, `Some(false)` for
/// Hide or Disable, `None` when the pair is missing or not exactly one condition holds.
fn shown(
    p: &Package,
    state: &cond::State,
    dialog: &str,
    control: &str,
) -> Result<Option<bool>, String> {
    let t = "ControlCondition";
    let mut on = None;
    let mut off = None;
    for r in p.rows(t) {
        if p.cell(t, r, "Dialog_") != dialog || p.cell(t, r, "Control_") != control {
            continue;
        }
        let value = cond::eval(&p.cell(t, r, "Condition"), state)?;
        match p.cell(t, r, "Action").as_str() {
            "Show" | "Enable" => on = Some(value),
            "Hide" | "Disable" => off = Some(value),
            _ => {}
        }
    }
    Ok(match (on, off) {
        (Some(a), Some(b)) if a != b => Some(a),
        _ => None,
    })
}

/// Item 211 (D-01, D-02, rules of 2026-11-10), evaluated over the package's own conditions
/// ([`cond`]): a double-clicked first install on an AMD, Intel or unknown CPU (a virtual machine), with and without the
/// SDK and PawnIO, shows the setup dialog with Install enabled and the reader set to the signed-in user; the AMD texts
/// show on an AMD CPU only; the hardware sensors box shows, checked, when a prerequisite is found; every Show/Hide pair
/// of the setup dialog gives one value. An elevated window under Administrator protection sets no reader and keeps
/// Install disabled without READER_SID. The real engine's evaluation is `scripts/dev/msi-sdk-dialog.ps1`.
pub fn scenarios(p: &Package) -> Vec<String> {
    let mut out = Vec::new();
    let user = "S-1-5-21-1111111111-2222222222-3333333333-1001";
    let sdk = r"C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin\Platform.dll";
    let pawnio_file = r"C:\Program Files\PawnIO\PawnIOLib.dll";
    let t = "Control";
    let setup_controls: Vec<(String, String)> = p
        .rows(t)
        .iter()
        .filter(|r| p.cell(t, r, "Dialog_") == SETUP_DIALOG)
        .map(|r| {
            (
                p.cell(t, r, "Control"),
                p.cell(t, r, "Text").to_ascii_lowercase(),
            )
        })
        .collect();
    let paired: Vec<&String> = setup_controls
        .iter()
        .map(|(c, _)| c)
        .filter(|c| {
            p.rows("ControlCondition").iter().any(|r| {
                p.cell("ControlCondition", r, "Dialog_") == SETUP_DIALOG
                    && p.cell("ControlCondition", r, "Control_") == **c
            })
        })
        .collect();
    let amd_controls: Vec<&String> = setup_controls
        .iter()
        .filter(|(_, text)| names_amd(text))
        .map(|(c, _)| c)
        .collect();
    let mut check = |what: &str,
                     state: &cond::State,
                     amd: bool,
                     found: bool|
     -> Result<(), String> {
        if !cond::eval(&dialog_condition(p, SETUP_DIALOG), state)? {
            out.push(format!("scenario {what}: the setup dialog does not show"));
        }
        if shown(p, state, SETUP_DIALOG, "Install")? != Some(true) {
            out.push(format!("scenario {what}: Install is not enabled"));
        }
        if state.properties.get(UI_READER).map(String::as_str) != Some(user) {
            out.push(format!(
                "scenario {what}: the reader is not the signed-in user"
            ));
        }
        for c in &paired {
            if shown(p, state, SETUP_DIALOG, c)?.is_none() {
                out.push(format!(
                    "scenario {what}: {c} has no single Show/Hide value"
                ));
            }
        }
        for c in &amd_controls {
            if !amd && shown(p, state, SETUP_DIALOG, c)? != Some(false) {
                out.push(format!("scenario {what}: the AMD text {c} shows"));
            }
        }
        let sensors = shown(p, state, SETUP_DIALOG, "Sensors")?;
        let checked = state
            .properties
            .get("PERFY_UI_SENSORS")
            .is_some_and(|v| !v.is_empty());
        if sensors != Some(found) || checked != found {
            out.push(format!(
                "scenario {what}: the hardware sensors box is {sensors:?} and checked {checked}, not {found}"
            ));
        }
        Ok(())
    };
    let mut errors = Vec::new();
    for vendor in ["AuthenticAMD", "GenuineIntel", ""] {
        for with_sdk in [true, false] {
            for with_pawnio in [true, false] {
                let what = format!(
                    "first install, double-clicked, CPU {vendor:?}, SDK {with_sdk}, PawnIO {with_pawnio}"
                );
                let props = [
                    ("UserSID", user),
                    ("PERFY_CPU_VENDOR", vendor),
                    ("PERFY_RMSDK_PLATFORM", if with_sdk { sdk } else { "" }),
                    ("PERFY_RMSDK_DEVICE", if with_sdk { sdk } else { "" }),
                    ("PERFY_PAWNIO", if with_pawnio { pawnio_file } else { "" }),
                    ("PERFY_ADMIN_APPROVAL", "#2"),
                ];
                let amd = vendor == "AuthenticAMD";
                let found = (amd && with_sdk) || with_pawnio;
                if let Err(e) =
                    scenario_state(p, &props).and_then(|state| check(&what, &state, amd, found))
                {
                    errors.push(format!("scenario {what}: {e}"));
                }
            }
        }
    }
    // An elevated window under Administrator protection runs as a separate system-managed account.
    let what = "first install, elevated window, Administrator protection";
    let elevated = [
        ("UserSID", user),
        ("PERFY_CPU_VENDOR", "AuthenticAMD"),
        ("MsiRunningElevated", "1"),
        ("PERFY_ADMIN_APPROVAL", "#2"),
    ];
    match scenario_state(p, &elevated) {
        Ok(state) => {
            let enabled = shown(p, &state, SETUP_DIALOG, "Install");
            if state.properties.contains_key(UI_READER) || enabled != Ok(Some(false)) {
                errors.push(format!(
                    "scenario {what}: a reader is taken from the elevated window's account (Install {enabled:?})"
                ));
            }
        }
        Err(e) => errors.push(format!("scenario {what}: {e}")),
    }
    // 211b L1: an elevated window, with or without Administrator protection, never names its own account
    // ([LogonUser]) as the reader; without Administrator protection it can still install.
    for (what, approval) in [
        (
            "first install, elevated window, Administrator protection",
            "#2",
        ),
        (
            "first install, elevated window, no Administrator protection",
            "#1",
        ),
    ] {
        let props = [
            ("UserSID", user),
            ("PERFY_CPU_VENDOR", "GenuineIntel"),
            ("MsiRunningElevated", "1"),
            ("PERFY_ADMIN_APPROVAL", approval),
        ];
        let state = match scenario_state(p, &props) {
            Ok(s) => s,
            Err(e) => {
                errors.push(format!("scenario {what}: {e}"));
                continue;
            }
        };
        for (c, text) in &setup_controls {
            if text.contains("[logonuser]") && shown(p, &state, SETUP_DIALOG, c) != Ok(Some(false))
            {
                errors.push(format!(
                    "scenario {what}: {c} names the elevated window's own account as the reader"
                ));
            }
        }
        if approval == "#1" && shown(p, &state, SETUP_DIALOG, "Install") != Ok(Some(true)) {
            errors.push(format!("scenario {what}: Install is not enabled"));
        }
    }
    out.extend(errors);
    out
}

/// The InstallUISequence condition of `dialog` (empty when it is not sequenced).
fn dialog_condition(p: &Package, dialog: &str) -> String {
    p.find("InstallUISequence", "Action", dialog)
        .map(|r| p.cell("InstallUISequence", r, "Condition"))
        .unwrap_or_else(|| "0".to_owned())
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

/// The tab order (BC-2919). Windows Installer creates only the buttons a message needs on the Error dialog, and its
/// documentation says their focus should not be linked through Control_Next: a link to a button that was not created
/// fails the dialog with internal error 2814 instead of showing the message (seen 2026-11-08 on a launch condition).
/// So on [`ERROR_DIALOG`] no button has a Control_Next and no control names a button as its next one, and
/// Control_First is ErrorText. On every dialog, each Control_Next names a control of the same dialog.
pub fn tab_order(p: &Package) -> Vec<String> {
    let mut out = Vec::new();
    let t = "Control";
    let controls: BTreeSet<(String, String)> = p
        .rows(t)
        .iter()
        .map(|r| (p.cell(t, r, "Dialog_"), p.cell(t, r, "Control")))
        .collect();
    for row in p.rows(t) {
        let dialog = p.cell(t, row, "Dialog_");
        let control = p.cell(t, row, "Control");
        let next = p.cell(t, row, "Control_Next");
        if next.is_empty() {
            continue;
        }
        if !controls.contains(&(dialog.clone(), next.clone())) {
            out.push(format!(
                "control {dialog}/{control} names a missing next control {next}"
            ));
        }
        if dialog == ERROR_DIALOG {
            if ERROR_BUTTONS.contains(&control.as_str()) {
                out.push(format!(
                    "error dialog button {control} is in the tab order (next {next})"
                ));
            }
            if ERROR_BUTTONS.contains(&next.as_str()) {
                out.push(format!(
                    "control {dialog}/{control} links to the error dialog button {next}"
                ));
            }
        }
    }
    match p.find("Dialog", "Dialog", ERROR_DIALOG) {
        Some(row) => {
            let first = p.cell("Dialog", row, "Control_First");
            if first != "ErrorText" {
                out.push(format!(
                    "the error dialog's first control is {first:?}, not ErrorText"
                ));
            }
        }
        None => out.push(format!("the error dialog {ERROR_DIALOG} is missing")),
    }
    out
}

/// Advance widths of Segoe UI 9 pt (the dialogs' `PerfyFont`), characters U+0020 to U+007E, in hundredths of a
/// dialog unit: for each character the largest of its hinted GDI widths (`GetCharWidth32W`) at 96, 120, 144, 168,
/// 192, 216, 240 and 288 dpi, a dialog unit being 2.0811 px at 144 dpi (measured 2026-11-11: a 370 x 270 dialog has a
/// 770 x 562 px client area at 150 %) and proportional to the dpi.
const SEGOE_9: [u16; 95] = [
    253, 260, 361, 529, 481, 721, 721, 217, 289, 289, 385, 606, 217, 361, 217, 361, 481, 481, 481,
    481, 481, 481, 481, 481, 481, 481, 217, 217, 606, 606, 606, 404, 837, 577, 519, 577, 635, 462,
    433, 609, 649, 248, 330, 519, 433, 793, 659, 673, 505, 673, 536, 481, 505, 609, 548, 824, 529,
    505, 519, 289, 361, 289, 606, 371, 248, 462, 529, 433, 529, 469, 289, 529, 505, 231, 231, 433,
    231, 793, 505, 529, 529, 529, 313, 385, 289, 505, 433, 649, 412, 433, 412, 289, 231, 289, 606,
];
/// The same for Segoe UI 12 pt bold (`PerfyTitleFont`).
const SEGOE_12_BOLD: [u16; 95] = [
    346, 404, 577, 701, 692, 1010, 1010, 361, 433, 433, 541, 829, 337, 481, 337, 529, 692, 692,
    692, 692, 692, 692, 692, 692, 692, 692, 337, 337, 829, 829, 829, 529, 1118, 829, 757, 721, 865,
    649, 618, 833, 901, 385, 529, 769, 601, 1118, 938, 865, 721, 865, 769, 659, 692, 865, 793,
    1154, 769, 721, 721, 433, 519, 433, 829, 505, 385, 649, 721, 577, 721, 649, 462, 721, 721, 361,
    361, 659, 361, 1082, 721, 721, 721, 721, 481, 529, 462, 721, 649, 938, 649, 649, 577, 433, 404,
    433, 829,
];
/// Height of one line in dialog units: 25 px at 144 dpi for Segoe UI 9 pt (12.0 units, the largest of the scales
/// above), 16 units for the 12 pt title font.
const LINE_9: u32 = 12;
const LINE_12: u32 = 16;
/// Margin on each line's width, in percent, over the widths above.
const FIT_MARGIN: u32 = 3;
/// What a formatted `[Property]` reference is measured as: 20 capital W (a Windows account name has at most 20
/// characters).
const PROPERTY_STAND_IN: &str = "WWWWWWWWWWWWWWWWWWWW";
/// Width of a check box or option button's box and gap, in dialog units.
const BOX_WIDTH: u32 = 13;
/// Inner margins of a push button, in dialog units.
const BUTTON_PADDING: u32 = 8;

/// The text a control shows: without its `{\style}` prefix, with each `[Property]` replaced by
/// [`PROPERTY_STAND_IN`], hyperlink tags removed and, unless `no_prefix`, `&` mnemonics removed (`&&` shows `&`);
/// and whether the title style is used.
fn shown_text(text: &str, no_prefix: bool) -> (String, bool) {
    let mut rest = text;
    let mut title = false;
    if let Some(after) = rest.strip_prefix("{\\").or_else(|| rest.strip_prefix("{&"))
        && let Some(end) = after.find('}')
    {
        title = after.get(..end) == Some("PerfyTitleFont");
        rest = after.get(end + 1..).unwrap_or("");
    }
    let mut out = String::new();
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '[' => {
                let mut name = String::new();
                for d in chars.by_ref() {
                    if d == ']' {
                        break;
                    }
                    name.push(d);
                }
                // Item 229: the main button's label property is measured as its widest label.
                if name == UI_BUTTON {
                    let widest = UI_BUTTON_LABELS
                        .iter()
                        .max_by_key(|l| text_width(l, title))
                        .copied()
                        .unwrap_or_default();
                    out.push_str(widest);
                } else {
                    out.push_str(PROPERTY_STAND_IN);
                }
            }
            '<' => {
                for d in chars.by_ref() {
                    if d == '>' {
                        break;
                    }
                }
            }
            '&' if !no_prefix => {
                if chars.peek() == Some(&'&') {
                    chars.next();
                    out.push('&');
                }
            }
            _ => out.push(c),
        }
    }
    (out, title)
}

/// Width of `text` in hundredths of a dialog unit (a character outside the table counts as the widest one).
fn text_width(text: &str, title: bool) -> u32 {
    let table: &[u16; 95] = if title { &SEGOE_12_BOLD } else { &SEGOE_9 };
    let widest = table.iter().copied().max().unwrap_or(0);
    text.chars()
        .map(|c| {
            let w = (c as u32)
                .checked_sub(0x20)
                .and_then(|i| table.get(i as usize).copied())
                .unwrap_or(widest);
            u32::from(w)
        })
        .fold(0u32, u32::saturating_add)
}

/// Lines `text` takes when wrapped at spaces into `width` dialog units, as `DrawText` with `DT_WORDBREAK` does (it
/// can also break after a hyphen, which needs no more lines than this).
fn wrapped_lines(text: &str, width: u32, title: bool) -> u32 {
    let room = width.saturating_mul(100).saturating_mul(100) / (100 + FIT_MARGIN);
    let mut lines = 0u32;
    for paragraph in text.split('\n') {
        let mut current: Option<String> = None;
        lines = lines.saturating_add(1);
        for word in paragraph.split(' ') {
            let candidate = match &current {
                Some(c) => format!("{c} {word}"),
                None => word.to_string(),
            };
            if current.is_some() && text_width(&candidate, title) > room {
                lines = lines.saturating_add(1);
                current = Some(word.to_string());
            } else {
                current = Some(candidate);
            }
        }
    }
    lines
}

/// Item 216 (2026-11-11): every text the dialogs show fits its control at every display scale, without an
/// ellipsis, a clipped line or a label that runs into the next control (0.1.995 cut five texts of the setup page,
/// seen at 150 %). The measure is [`SEGOE_9`] wrapped at spaces: a control needs [`LINE_9`] units per line (a push
/// button one line); a check box's text starts after its box. The messages of the type-19 actions and the launch
/// conditions must fit the error dialog's ErrorText. Every control also lies inside its dialog.
pub fn text_fit(p: &Package) -> Vec<String> {
    let mut out = Vec::new();
    let t = "Control";
    let fits = |place: String, text: &str, kind: &str, width: u32, height: u32, no_prefix: bool| {
        let (shown, title) = shown_text(text, no_prefix);
        if shown.trim().is_empty() {
            return None;
        }
        let (room, max_lines) = match kind {
            "CheckBox" | "RadioButton" => (width.saturating_sub(BOX_WIDTH), u32::MAX),
            "PushButton" => (width.saturating_sub(BUTTON_PADDING), 1),
            _ => (width, u32::MAX),
        };
        let line = if title { LINE_12 } else { LINE_9 };
        let lines = wrapped_lines(&shown, room, title);
        let available = (height / line).max(1).min(max_lines);
        (lines > available).then(|| {
            format!(
                "{place} needs {lines} lines ({} units high), its {width} x {height} box holds {available}: {shown:?}",
                lines.saturating_mul(line)
            )
        })
    };
    let size = |table: &str, row: &[Field], w: &str, h: &str| {
        (
            u32::try_from(p.int(table, row, w).unwrap_or(0)).unwrap_or(0),
            u32::try_from(p.int(table, row, h).unwrap_or(0)).unwrap_or(0),
        )
    };
    for row in p.rows(t) {
        let dialog = p.cell(t, row, "Dialog_");
        let control = p.cell(t, row, "Control");
        let kind = p.cell(t, row, "Type");
        let (width, height) = size(t, row, "Width", "Height");
        let (x, y) = size(t, row, "X", "Y");
        if let Some(d) = p.find("Dialog", "Dialog", &dialog) {
            let (dw, dh) = size("Dialog", d, "Width", "Height");
            if x.saturating_add(width) > dw || y.saturating_add(height) > dh {
                out.push(format!(
                    "control {dialog}/{control} ({x}, {y}, {width} x {height}) leaves its {dw} x {dh} dialog"
                ));
            }
        }
        if !matches!(
            kind.as_str(),
            "Text" | "CheckBox" | "RadioButton" | "PushButton" | "Hyperlink"
        ) {
            continue;
        }
        let no_prefix = p.int(t, row, "Attributes").unwrap_or(0) & 0x2_0000 != 0;
        out.extend(fits(
            format!("control {dialog}/{control}"),
            &p.cell(t, row, "Text"),
            &kind,
            width,
            height,
            no_prefix || kind == "Hyperlink",
        ));
    }
    let error_box = p
        .rows(t)
        .iter()
        .find(|r| p.cell(t, r, "Dialog_") == ERROR_DIALOG && p.cell(t, r, "Control") == "ErrorText")
        .map(|r| size(t, r, "Width", "Height"));
    let Some((ew, eh)) = error_box else {
        out.push(format!("the error dialog {ERROR_DIALOG} has no ErrorText"));
        return out;
    };
    for row in p.rows("CustomAction") {
        if p.int("CustomAction", row, "Type") == Some(19) {
            out.extend(fits(
                format!("message of {}", p.cell("CustomAction", row, "Action")),
                &p.cell("CustomAction", row, "Target"),
                "Text",
                ew,
                eh,
                true,
            ));
        }
    }
    for row in p.rows("LaunchCondition") {
        out.extend(fits(
            format!(
                "launch condition message {:?}",
                p.cell("LaunchCondition", row, "Condition")
            ),
            &p.cell("LaunchCondition", row, "Description"),
            "Text",
            ew,
            eh,
            true,
        ));
    }
    // Item 237: the package's own engine messages.
    for row in p.rows("Error") {
        out.extend(fits(
            format!("error message {}", p.cell("Error", row, "Error")),
            &p.cell("Error", row, "Message"),
            "Text",
            ew,
            eh,
            true,
        ));
    }
    out
}

/// Every rule.
pub fn check(p: &Package, dll_sha256: &str, icon_sha256: &str) -> Vec<String> {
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
    out.extend(prerequisite(p));
    out.extend(ui(p));
    out.extend(vendor_texts(p));
    out.extend(wording(p));
    out.extend(launch_conditions(p));
    out.extend(error_messages(p));
    out.extend(ui_reader(p));
    out.extend(scenarios(p));
    out.extend(tab_order(p));
    out.extend(text_fit(p));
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
            .find(|r| r[0] == s(SETUP_DIALOG) && r[1] == s(control) && r[2] == s(action))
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

    /// #145 (review H2): the installer registers, for both event sources, the message file the services check
    /// (`perfy_win::eventlog::MESSAGE_FILE_IN_WINDOWS` under `%SystemRoot%`, REG_EXPAND_SZ); a mismatch would make
    /// both services drop their event log silently.
    #[test]
    fn the_installer_registers_the_message_file_the_services_check() {
        let wxs = include_str!("../../../../installer/perfy.wxs");
        let value = format!(
            r#"Name="EventMessageFile" Type="expandable" Value="%SystemRoot%\{}""#,
            perfy_win::eventlog::MESSAGE_FILE_IN_WINDOWS
        );
        assert_eq!(wxs.matches(value.as_str()).count(), 2, "{value}");
        assert_eq!(wxs.matches("EventMessageFile").count(), 2);
    }

    #[test]
    fn the_reviewed_tables_pass() {
        let found = check(&reviewed(), EMPTY, EMPTY);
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
            // Item 211 (D-05): Modify and Repair stay offered, and the maintenance dialog stays sequenced.
            ("Property: unexpected ARPNOMODIFY", |p| {
                push_row(p, "Property", vec![s("ARPNOMODIFY"), s("1")]);
            }),
            (
                "dialog sequence: missing InstallUISequence | PerfyMaintenanceDlg",
                |p| {
                    let t = p.tables.get_mut("InstallUISequence").unwrap();
                    t.rows.retain(|r| r[0] != s(MAINTENANCE_DIALOG));
                },
            ),
            // Item 211 (DQ-2): a secure property beyond the reviewed list (here a folder the broker reads).
            ("property SecureCustomProperties", |p| {
                set_cell(
                    p,
                    "Property",
                    "Property",
                    "SecureCustomProperties",
                    "Value",
                    s(&format!("PAWNIO_DIR;{SECURE_PROPERTIES}")),
                );
            }),
            // Item 211: a user-interface setter that runs code, or one in the execute sequence.
            ("custom action SetPerfyUiSensors is", |p| {
                set_cell(
                    p,
                    "CustomAction",
                    "Action",
                    "SetPerfyUiSensors",
                    "Type",
                    Field::Int(1),
                );
            }),
            (
                "SetPerfyUiReader is sequenced in InstallExecuteSequence",
                |p| {
                    push_row(
                        p,
                        "InstallExecuteSequence",
                        vec![s("SetPerfyUiReader"), s("NOT Installed"), Field::Int(1203)],
                    );
                },
            ),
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
                    "ARPPRODUCTICON",
                    "Value",
                    s("[%TEMP]"),
                );
            }),
            ("RemoveExistingProducts (6650) is not action 4", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "RemoveExistingProducts",
                    "Sequence",
                    Field::Int(6650),
                );
            }),
            // Regression (732): the place of StopServices up to 0.3.485, where the older product's removal stops the
            // services itself, and its rollback starts them without their settings.
            ("StopServices (1900) is not action 1", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "StopServices",
                    "Sequence",
                    Field::Int(1900),
                );
            }),
            ("StopServices runs on \"NOT UPGRADINGPRODUCTCODE\"", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "StopServices",
                    "Condition",
                    s("NOT UPGRADINGPRODUCTCODE"),
                );
            }),
            // 732: run before StopServices, the rollback action would come after the engine has started the services.
            ("PerfyServicesRollback (1499) is not action 2", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "PerfyServicesRollback",
                    "Sequence",
                    Field::Int(1499),
                );
            }),
            // 732: skipped in a first install, RemoveExistingProducts ended it with error 2613 (Windows Sandbox).
            (
                "InstallExecute runs on \"NOT Installed AND WIX_UPGRADE_DETECTED\"",
                |p| {
                    set_cell(
                        p,
                        "InstallExecuteSequence",
                        "Action",
                        "InstallExecute",
                        "Condition",
                        s(UPGRADE),
                    );
                },
            ),
            ("InstallExecuteAgain is in", |p| {
                push_row(
                    p,
                    "InstallExecuteSequence",
                    vec![s("InstallExecuteAgain"), Field::Null, Field::Int(6500)],
                );
            }),
            (
                "LaunchCondition NOT RollbackDisabled OR (Installed AND REMOVE~=\"ALL\") is missing",
                |p| {
                    let t = p.tables.get_mut("LaunchCondition").unwrap();
                    t.rows.retain(|r| r[0] != s(ROLLBACK_CONDITION));
                },
            ),
            // Item 211 (D-06): a launch condition that also applies to the removal of an installed Perfy.
            (
                "launch condition NOT RollbackDisabled also applies to the removal",
                |p| {
                    set_cell(
                        p,
                        "LaunchCondition",
                        "Condition",
                        ROLLBACK_CONDITION,
                        "Condition",
                        s("NOT RollbackDisabled"),
                    );
                },
            ),
            (
                "launch condition VersionNT64 AND PERFY_OS_BUILD >= 22000 also applies to the removal",
                |p| {
                    set_cell(
                        p,
                        "LaunchCondition",
                        "Condition",
                        OS_CONDITION,
                        "Condition",
                        s("VersionNT64 AND PERFY_OS_BUILD >= 22000"),
                    );
                },
            ),
            // The searches and launch conditions are exact sets; DEC-186 removed the VC runtime prerequisite,
            // and its rows must not come back.
            ("AppSearch: unexpected", |p| {
                push_row(
                    p,
                    "AppSearch",
                    vec![s("PERFY_VCRUNTIME140"), s("PerfyVcRuntimeFile")],
                );
            }),
            ("Signature: unexpected", |p| {
                set_cell(
                    p,
                    "Signature",
                    "Signature",
                    "PerfyRmsdkPlatformFile",
                    "FileName",
                    s("vcruntime140.dll"),
                );
            }),
            ("DrLocator: unexpected", |p| {
                set_cell(
                    p,
                    "DrLocator",
                    "Signature_",
                    "PerfyRmsdkPlatformDir",
                    "Path",
                    s("[System64Folder]"),
                );
            }),
            ("DrLocator: unexpected", |p| {
                set_cell(
                    p,
                    "DrLocator",
                    "Signature_",
                    "PerfyRmsdkPlatformDir",
                    "Depth",
                    Field::Int(2),
                );
            }),
            // BC-2919: the error dialog's buttons stay out of the tab order.
            ("error dialog button O is in the tab order", |p| {
                set_cell(p, "Control", "Control", "O", "Control_Next", s("ErrorText"));
            }),
            ("links to the error dialog button A", |p| {
                set_cell(p, "Control", "Control", "ErrorText", "Control_Next", s("A"));
            }),
            ("names a missing next control Nowhere", |p| {
                set_cell(
                    p,
                    "Control",
                    "Control",
                    "ErrorText",
                    "Control_Next",
                    s("Nowhere"),
                );
            }),
            (
                "the error dialog's first control is \"Y\", not ErrorText",
                |p| {
                    set_cell(p, "Dialog", "Dialog", ERROR_DIALOG, "Control_First", s("Y"));
                },
            ),
            ("LaunchCondition: unexpected 1", |p| {
                push_row(p, "LaunchCondition", vec![s("1"), s("x")]);
            }),
            (
                "LaunchCondition: unexpected Installed OR PERFY_VCRUNTIME140",
                |p| {
                    push_row(
                        p,
                        "LaunchCondition",
                        vec![
                            s("Installed OR PERFY_VCRUNTIME140"),
                            s("Perfy needs the runtime."),
                        ],
                    );
                },
            ),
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
                "LaunchCondition Installed OR (VersionNT64 AND PERFY_OS_BUILD >= 22000) is missing",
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
            let found = check(&p, EMPTY, EMPTY);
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
            if row[0] == s(SETUP_DIALOG) && row[1] == s(SDK_LINK_CONTROL) {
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

    /// Sets the Ordering of the ControlEvent rows of `dialog` / `control` with `event`.
    fn set_event_ordering(p: &mut Package, dialog: &str, control: &str, event: &str, order: Field) {
        let t = p.tables.get_mut("ControlEvent").unwrap();
        for row in &mut t.rows {
            if row[0] == s(dialog) && row[1] == s(control) && row[2] == s(event) {
                row[5] = order.clone();
            }
        }
    }

    /// AGENT-UPGRADE (item 207, R13-F01): the reviewed package has the Restart Manager dialog, whose Close and
    /// continue button asks for the shutdown before it ends the dialog and binds only the engine's list; the
    /// shutdown event anywhere else, after the EndDialog, or the dialog missing is refused.
    #[test]
    fn the_restart_manager_dialog_only_closes_the_listed_applications() {
        let p = reviewed();
        assert!(p.find("Dialog", "Dialog", RM_DIALOG).is_some());
        let events = joined(
            &p,
            "ControlEvent",
            &["Dialog_", "Control_", "Event", "Argument", "Ordering"],
        );
        assert!(
            events.contains("MsiRMFilesInUse | Close | [PERFY_RM_TRIED] | 1 | 1")
                && events.contains("MsiRMFilesInUse | Close | RMShutdownAndRestart | 0 | 2")
                && events.contains("MsiRMFilesInUse | Close | EndDialog | Return | 3"),
            "{events:#?}"
        );
        type Edit = fn(&mut Package);
        let variants: Vec<(&str, Edit)> = vec![
            (
                "ControlEvent: unexpected FilesInUse | Retry | RMShutdownAndRestart",
                |p| {
                    push_row(
                        p,
                        "ControlEvent",
                        vec![
                            s("FilesInUse"),
                            s("Retry"),
                            s(RM_EVENT),
                            s("0"),
                            s("1"),
                            Field::Int(0),
                        ],
                    );
                },
            ),
            (
                "MsiRMFilesInUse/Close publishes RMShutdownAndRestart (ordering 4) after EndDialog (ordering 3)",
                |p| set_event_ordering(p, RM_DIALOG, RM_CLOSE_CONTROL, RM_EVENT, Field::Int(4)),
            ),
            // 211b: the forced shutdown removed, or the second showing that offers Close and continue again.
            ("Property: missing MSIRMSHUTDOWN", |p| {
                p.tables
                    .get_mut("Property")
                    .unwrap()
                    .rows
                    .retain(|r| r[0] != s("MSIRMSHUTDOWN"));
            }),
            (
                "ControlCondition: unexpected MsiRMFilesInUse | Close | Hide | 0",
                |p| {
                    let t = p.tables.get_mut("ControlCondition").unwrap();
                    for row in &mut t.rows {
                        if row[0] == s(RM_DIALOG)
                            && row[1] == s(RM_CLOSE_CONTROL)
                            && row[2] == s("Hide")
                        {
                            row[3] = s("0");
                        }
                    }
                },
            ),
            // Review L5: an event without an Ordering on that button, whichever of the two.
            (
                "MsiRMFilesInUse/Close publishes RMShutdownAndRestart without an Ordering",
                |p| set_event_ordering(p, RM_DIALOG, RM_CLOSE_CONTROL, RM_EVENT, Field::Null),
            ),
            (
                "MsiRMFilesInUse/Close publishes EndDialog without an Ordering",
                |p| set_event_ordering(p, RM_DIALOG, RM_CLOSE_CONTROL, "EndDialog", Field::Null),
            ),
            (
                "control MsiRMFilesInUse/List binds the property MSIRMSHUTDOWN",
                |p| {
                    let t = p.tables.get_mut("Control").unwrap();
                    for row in &mut t.rows {
                        if row[0] == s(RM_DIALOG) && row[1] == s("List") {
                            row[8] = s("MSIRMSHUTDOWN");
                        }
                    }
                },
            ),
            ("Dialog: missing MsiRMFilesInUse", |p| {
                p.tables
                    .get_mut("Dialog")
                    .unwrap()
                    .rows
                    .retain(|r| r[0] != s(RM_DIALOG));
            }),
        ];
        for (what, edit) in variants {
            let mut p = reviewed();
            edit(&mut p);
            let found = check(&p, EMPTY, EMPTY);
            assert!(
                found.iter().any(|f| f.contains(what)),
                "variant {what}: {found:#?}"
            );
        }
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
                "ControlCondition: missing PerfySetupDlg | Download | Hide",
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
                "ControlCondition: missing PerfySetupDlg | Install | Disable",
                |p| {
                    let t = p.tables.get_mut("ControlCondition").unwrap();
                    t.rows.retain(|r| r[2] != s("Disable"));
                },
            ),
            // DEC-114, DEC-115, DEC-194: Install enabled always, or only with READER_SID; the upgrade text never shown.
            (
                "ControlCondition: unexpected PerfySetupDlg | Install | Enable | 1",
                |p| set_control_condition(p, "Install", "Enable", "1"),
            ),
            (
                "ControlCondition: unexpected PerfySetupDlg | Install | Enable | READER_SID OR WIX_UPGRADE_DETECTED",
                |p| {
                    set_control_condition(
                        p,
                        "Install",
                        "Enable",
                        "READER_SID OR WIX_UPGRADE_DETECTED",
                    )
                },
            ),
            (
                "ControlCondition: unexpected PerfySetupDlg | UpgradeText | Show | 0",
                |p| set_control_condition(p, "UpgradeText", "Show", "0"),
            ),
            // Item 211: Install disabled by an optional component (the scenarios find it), and an AMD text shown
            // on every CPU.
            ("Install is not enabled", |p| {
                set_control_condition(
                    p,
                    "Install",
                    "Enable",
                    "PERFY_UI_READER AND PERFY_SENSORS_FOUND",
                );
                set_control_condition(
                    p,
                    "Install",
                    "Disable",
                    "NOT (PERFY_UI_READER AND PERFY_SENSORS_FOUND)",
                );
            }),
            ("the AMD text AmdMissing shows", |p| {
                set_control_condition(
                    p,
                    "AmdMissing",
                    "Show",
                    "NOT (PERFY_RMSDK_PLATFORM AND PERFY_RMSDK_DEVICE)",
                );
                set_control_condition(
                    p,
                    "AmdMissing",
                    "Hide",
                    "PERFY_RMSDK_PLATFORM AND PERFY_RMSDK_DEVICE",
                );
            }),
            (
                "control PerfySetupDlg/AmdMissing names AMD but does not show on an AMD CPU only",
                |p| {
                    set_control_condition(
                        p,
                        "AmdMissing",
                        "Show",
                        "NOT (PERFY_RMSDK_PLATFORM AND PERFY_RMSDK_DEVICE)",
                    );
                },
            ),
            (
                "control PerfySetupDlg/SensorsAmd names AMD and is visible without a vendor condition",
                |p| {
                    let t = p.tables.get_mut("Control").unwrap();
                    for row in &mut t.rows {
                        if row[0] == s(SETUP_DIALOG) && row[1] == s("SensorsAmd") {
                            row[7] = Field::Int(3);
                        }
                    }
                },
            ),
            // The reader taken from an elevated window's account under Administrator protection.
            (
                "a reader is taken from the elevated window's account",
                |p| {
                    set_cell(
                        p,
                        "InstallUISequence",
                        "Action",
                        "SetPerfyUiReader",
                        "Condition",
                        s(
                            r#"NOT Installed AND NOT WIX_UPGRADE_DETECTED AND (UserSID << "S-1-5-21-" OR UserSID << "S-1-12-1-")"#,
                        ),
                    );
                },
            ),
            ("names PERFY_UI_READER outside its setter", |p| {
                set_cell(
                    p,
                    "CustomAction",
                    "Action",
                    "SetPerfyConfigure",
                    "Target",
                    s(
                        "v=1;root=[CommonAppDataFolder]Perfy;install=[INSTALLFOLDER];reader=[PERFY_UI_READER]",
                    ),
                );
            }),
            (
                "CustomAction.Target \"[LogonUser]\" contains [logonuser]",
                |p| {
                    set_cell(
                        p,
                        "CustomAction",
                        "Action",
                        "SetPerfyUiReader",
                        "Target",
                        s("[LogonUser]"),
                    );
                },
            ),
            // D-10: developer jargon in a dialog.
            ("holds the developer term \"staged\"", |p| {
                set_cell(
                    p,
                    "Control",
                    "Control",
                    "UpgradeText",
                    "Text",
                    s("Use the staged step to upgrade."),
                );
            }),
            // Code run from a control: a type-34 action opening the page from a DoAction event.
            (
                "ControlEvent: unexpected PerfySetupDlg | Download | DoAction",
                |p| {
                    push_row(
                        p,
                        "ControlEvent",
                        vec![
                            s(SETUP_DIALOG),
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
            // Property and feature-state events beyond the list: Core or ALL added, the broker selected from the
            // detection alone, PERFY_RECONFIGURE from the first page, another dialog.
            (
                "ControlEvent: unexpected PerfySetupDlg | Install | AddLocal | Broker | PERFY_RMSDK_PLATFORM AND PERFY_RMSDK_DEVICE",
                |p| {
                    push_row(
                        p,
                        "ControlEvent",
                        vec![
                            s(SETUP_DIALOG),
                            s("Install"),
                            s("AddLocal"),
                            s("Broker"),
                            s(SDK_FOUND),
                            Field::Int(2),
                        ],
                    );
                },
            ),
            // 733: the page's Remove Perfy as it was up to 0.3.485, which ended every removal.
            (
                "control event Remove of PerfyMaintenanceDlg/Remove with ALL names the features",
                |p| {
                    let t = p.tables.get_mut("ControlEvent").unwrap();
                    for r in &mut t.rows {
                        if r[0] == s(MAINTENANCE_DIALOG) && r[2] == s("[REMOVE]") {
                            r[2] = s("Remove");
                        }
                    }
                },
            ),
            (
                "ControlEvent: unexpected PerfyMaintenanceDlg | Change | AddLocal | ALL",
                |p| {
                    push_row(
                        p,
                        "ControlEvent",
                        vec![
                            s(MAINTENANCE_DIALOG),
                            s("Change"),
                            s("AddLocal"),
                            s("ALL"),
                            s("1"),
                            Field::Int(1),
                        ],
                    );
                },
            ),
            (
                "ControlEvent: unexpected PerfySetupDlg | Install | [PERFY_RECONFIGURE]",
                |p| {
                    push_row(
                        p,
                        "ControlEvent",
                        vec![
                            s(SETUP_DIALOG),
                            s("Install"),
                            s("[PERFY_RECONFIGURE]"),
                            s("1"),
                            s("1"),
                            Field::Int(4),
                        ],
                    );
                },
            ),
            (
                "ControlEvent: unexpected PerfySetupDlg | Cancel | NewDialog",
                |p| {
                    let t = p.tables.get_mut("ControlEvent").unwrap();
                    for row in &mut t.rows {
                        if row[0] == s(SETUP_DIALOG) && row[1] == s("Cancel") {
                            row[2] = s("NewDialog");
                        }
                    }
                },
            ),
            // An event published after EndDialog is lost.
            (
                "PerfyMaintenanceDlg/Change publishes [PERFY_RECONFIGURE] (ordering 8) after EndDialog (ordering 7)",
                |p| {
                    set_event_ordering(
                        p,
                        MAINTENANCE_DIALOG,
                        "Change",
                        "[PERFY_RECONFIGURE]",
                        Field::Int(8),
                    );
                },
            ),
            // An input control.
            (
                "control PerfySetupDlg/Folder has the forbidden type PathEdit",
                |p| {
                    push_row(
                        p,
                        "Control",
                        control(SETUP_DIALOG, "Folder", "PathEdit", "RMSDK_DIR", ""),
                    );
                },
            ),
            (
                "check box: unexpected PerfySetupDlg/Broker | ADDLOCAL",
                |p| {
                    push_row(
                        p,
                        "Control",
                        control(SETUP_DIALOG, "Broker", "CheckBox", "ADDLOCAL", "Broker"),
                    );
                },
            ),
            (
                "control PerfySetupDlg/Account binds the property READER_SID",
                |p| {
                    push_row(
                        p,
                        "Control",
                        control(SETUP_DIALOG, "Account", "Text", "READER_SID", "x"),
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
                "dialog sequence: unexpected InstallUISequence | PerfySetupDlg | 1 | ",
                |p| {
                    set_cell(
                        p,
                        "InstallUISequence",
                        "Action",
                        SETUP_DIALOG,
                        "Condition",
                        s("1"),
                    );
                },
            ),
            (
                "dialog sequence: unexpected InstallExecuteSequence | PerfySetupDlg",
                |p| {
                    push_row(
                        p,
                        "InstallExecuteSequence",
                        vec![s(SETUP_DIALOG), s("NOT Installed"), Field::Int(1299)],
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
            ("names the detection property PERFY_RMSDK_PLATFORM", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "PerfyBrokerOn",
                    "Condition",
                    s("PERFY_RMSDK_PLATFORM AND (&Broker=3)"),
                );
            }),
            ("names the detection property PERFY_RMSDK_DEVICE", |p| {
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
                    s("PerfySetupDlg"),
                );
            }),
        ];
        for (what, edit) in variants {
            let mut p = reviewed();
            edit(&mut p);
            let found = check(&p, EMPTY, EMPTY);
            assert!(
                found.iter().any(|f| f.contains(what)),
                "variant {what}: {found:#?}"
            );
        }
    }

    /// DEC-115 (it reverses the BC-270 guard of DEC-114): a double-clicked upgrade runs from any folder. The
    /// package has no source-folder guard, nothing in it names `OriginalDatabase`, and Install's conditions are
    /// exactly `PERFY_UI_READER OR (READER_SID AND MsiRunningElevated) OR WIX_UPGRADE_DETECTED` (item 211) and its
    /// negation. Restoring the guard, a source-folder test in the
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
            .filter(|c| c.starts_with(&format!("{SETUP_DIALOG} | Install | ")))
            .collect();
        assert_eq!(
            install,
            [
                format!(
                    "{SETUP_DIALOG} | Install | Disable | NOT (PERFY_UI_READER OR (READER_SID AND MsiRunningElevated) OR WIX_UPGRADE_DETECTED)"
                ),
                format!(
                    "{SETUP_DIALOG} | Install | Enable | PERFY_UI_READER OR (READER_SID AND MsiRunningElevated) OR WIX_UPGRADE_DETECTED"
                ),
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
                "ControlCondition: unexpected PerfySetupDlg | Install | Enable | READER_SID OR (WIX_UPGRADE_DETECTED AND OriginalDatabase ~<< ",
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
            let found = check(&p, EMPTY, EMPTY);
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
            "{SETUP_DIALOG} | {SDK_LINK_CONTROL} | Hide | NOT {AMD_CPU} OR ({SDK_FOUND}) OR MsiRunningElevated"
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
                    || (a.kind == ERROR_ACTION && c.starts_with("Installed AND NOT AdminUser AND "))
                    || (a.kind == ERROR_ACTION && c.starts_with(r#"Installed AND REMOVE~="ALL" AND (("#))
                    || (a.kind == ERROR_ACTION
                        && c.starts_with(
                            r#"Installed AND NOT REMOVE~="ALL" AND (NOT PERFY_RECONFIGURE="1" OR REINSTALL) AND "#
                        ))
                    || c.starts_with(r#"REMOVE~="ALL" AND NOT UPGRADINGPRODUCTCODE"#)
                    || c == format!(
                        r#"REMOVE~="ALL" OR ({UPGRADE}) OR ((&Broker=2) AND (!Broker=3) AND PERFY_RECONFIGURE="1" AND NOT REINSTALL AND NOT REMOVE~="ALL")"#
                    )
                    || c.contains(
                        r#"AND (NOT Installed OR (PERFY_RECONFIGURE="1" AND NOT REINSTALL"#
                    ),
                "{}: {c}",
                a.name
            );
            // No action takes a value from UserSID or LogonUser; 211b L1: the reader's copy compares the client's
            // reader with the server's UserSID, as a guard only.
            let guard = format!("{UI_READER}=UserSID");
            let rest = c.replacen(&guard, "", usize::from(a.name == "SetPerfyReaderFromUi"));
            assert!(
                !rest.contains("UserSID") && !rest.contains("LogonUser"),
                "{}",
                a.name
            );
        }
    }

    /// 732: the services' rollback is scheduled in every run that deletes a service and in no other, whatever the
    /// client passes.
    #[test]
    fn the_services_rollback_runs_where_a_service_is_deleted() {
        let rollback = condition_of("PerfyServicesRollback");
        assert!(
            rollback.len() <= 255,
            "ICE03: {} characters",
            rollback.len()
        );
        // The properties, and the broker's action and installed states.
        let run = |condition: &str, properties: &[&str], action: i32, installed: i32| {
            let mut s = cond::State::default();
            for name in properties {
                let (name, value) = name.split_once('=').unwrap_or((name, "1"));
                s.set(name, value);
            }
            s.action.insert("Broker".into(), action);
            s.installed.insert("Broker".into(), installed);
            cond::eval(condition, &s).unwrap()
        };
        // What runs, its properties, the broker's two states, and whether the action runs.
        type Case = (&'static str, &'static [&'static str], i32, i32, bool);
        let cases: [Case; 10] = [
            ("a first install", &[], 3, -1, false),
            ("an upgrade", &["WIX_UPGRADE_DETECTED"], 3, -1, true),
            ("a removal", &["Installed", "REMOVE=ALL"], 2, 3, true),
            (
                "the old product's removal in an upgrade",
                &["Installed", "REMOVE=ALL", "UPGRADINGPRODUCTCODE"],
                2,
                3,
                true,
            ),
            (
                "the removal of the broker",
                &["Installed", "REMOVE=Broker", "PERFY_RECONFIGURE=1"],
                2,
                3,
                true,
            ),
            (
                "the addition of the broker",
                &["Installed", "ADDLOCAL=Broker", "PERFY_RECONFIGURE=1"],
                3,
                2,
                false,
            ),
            (
                "the removal of Frame timing",
                &["Installed", "REMOVE=FrameTiming", "PERFY_RECONFIGURE=1"],
                -1,
                3,
                false,
            ),
            ("a repair", &["Installed", "REINSTALL=ALL"], 5, 3, false),
            (
                "a repair with every secure property",
                &[
                    "Installed",
                    "REINSTALL=ALL",
                    "PERFY_RECONFIGURE=1",
                    "WIX_UPGRADE_DETECTED",
                ],
                5,
                3,
                false,
            ),
            (
                "a maintenance run that changes nothing",
                &["Installed", "WIX_UPGRADE_DETECTED"],
                -1,
                3,
                false,
            ),
        ];
        for (what, properties, action, installed, gives_back) in cases {
            assert_eq!(
                run(&rollback, properties, action, installed),
                gives_back,
                "{what}"
            );
        }
    }

    /// 211b L1: the client's reader reaches READER_SID only when it is the account the installation runs for (the
    /// server's UserSID) and no command line gave READER_SID; the page never names an elevated window's account.
    #[test]
    fn the_ui_reader_reaches_reader_sid_only_for_the_installing_user() {
        let condition = condition_of("SetPerfyReaderFromUi");
        let me = "S-1-5-21-1111111111-2222222222-3333333333-1001";
        let other = "S-1-5-21-1111111111-2222222222-3333333333-1002";
        for (user, given, want) in [(me, "", true), (other, "", false), (me, other, false)] {
            let mut state = cond::State::default();
            state.set("PERFY_UI_READER", me);
            state.set("UserSID", user);
            state.set("READER_SID", given);
            assert_eq!(cond::eval(&condition, &state), Ok(want), "{user} {given}");
        }
        type Edit = fn(&mut Package);
        let variants: Vec<(&str, Edit)> = vec![
            ("SetPerfyReaderFromUi runs on", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "SetPerfyReaderFromUi",
                    "Condition",
                    s(
                        "NOT Installed AND NOT WIX_UPGRADE_DETECTED AND NOT READER_SID AND PERFY_UI_READER",
                    ),
                );
            }),
            (
                "ReaderUser names the elevated window's own account as the reader",
                |p| {
                    set_control_condition(
                        p,
                        "ReaderUser",
                        "Show",
                        "NOT WIX_UPGRADE_DETECTED AND PERFY_UI_READER",
                    );
                    set_control_condition(
                        p,
                        "ReaderUser",
                        "Hide",
                        "WIX_UPGRADE_DETECTED OR NOT PERFY_UI_READER",
                    );
                },
            ),
            // 211b L2: the rollback exception widened to every removal, and a reworded message.
            (
                "launch condition NOT RollbackDisabled OR REMOVE~=\"ALL\" also applies",
                |p| {
                    set_cell(
                        p,
                        "LaunchCondition",
                        "Condition",
                        ROLLBACK_CONDITION,
                        "Condition",
                        s(r#"NOT RollbackDisabled OR REMOVE~="ALL""#),
                    );
                },
            ),
            ("launch condition text: unexpected Privileged | ", |p| {
                set_cell(
                    p,
                    "LaunchCondition",
                    "Condition",
                    "Privileged",
                    "Description",
                    s("Run docs\\install.md section 3."),
                );
            }),
            // Item 237: the package words exactly one engine message, in user terms.
            (
                "Error message: unexpected 1611 | Close the programs.",
                |p| {
                    p.tables.get_mut("Error").unwrap().rows[0][1] = s("Close the programs.");
                },
            ),
            ("Error message: unexpected 1610 | ", |p| {
                push_row(p, "Error", vec![Field::Int(1610), s("x")]);
            }),
            ("Error message: missing 1611 | ", |p| {
                p.tables.get_mut("Error").unwrap().rows.clear();
            }),
            (
                "error message 1611 \"Run msiexec.\" holds the developer term",
                |p| {
                    p.tables.get_mut("Error").unwrap().rows[0][1] = s("Run msiexec.");
                },
            ),
        ];
        for (what, edit) in variants {
            let mut p = reviewed();
            edit(&mut p);
            let found = check(&p, EMPTY, EMPTY);
            assert!(
                found.iter().any(|f| f.contains(what)),
                "variant {what}: {found:#?}"
            );
        }
    }

    /// 211c (MSI-T25, Sandbox run of 0.1.981): a standard user's maintenance (AdminUser unset where User Account
    /// Control is off; Windows Installer runs it elevated without a prompt) is refused when it changes a feature,
    /// passes PERFY_RECONFIGURE, repairs or removes the product; an administrator's change and the removal of the old
    /// product in an upgrade (it has AdminUser) are not. Sequenced before PerfyRefuseUnreconfiguredChange, whose
    /// message would point a standard user to a way that is refused.
    #[test]
    fn a_standard_users_maintenance_is_refused_and_an_administrators_is_not() {
        let c = condition_of("PerfyRefuseStandardUserChange");
        assert!(c.len() <= 255, "ICE03: {} characters", c.len());
        let run = |admin: bool, props: &[(&str, &str)], broker: (i32, i32)| {
            let mut s = cond::State::default();
            s.set("Installed", "00/00/0000");
            if admin {
                s.set("AdminUser", "1");
            }
            for (k, v) in props {
                s.set(k, v);
            }
            s.action.insert("Broker".into(), broker.0);
            s.installed.insert("Broker".into(), broker.1);
            s.action.insert("FrameTiming".into(), -1);
            s.installed.insert("FrameTiming".into(), 3);
            cond::eval(&c, &s).unwrap()
        };
        // MSI-T25's runs as a standard user: refused.
        assert!(run(
            false,
            &[("PERFY_RECONFIGURE", "1"), ("ADDLOCAL", "Broker")],
            (3, 2)
        ));
        assert!(
            run(false, &[], (3, 2)),
            "a feature change without PERFY_RECONFIGURE"
        );
        assert!(run(
            false,
            &[("REMOVE", "ALL"), ("PERFY_PURGE", "1")],
            (2, 3)
        ));
        assert!(run(false, &[("REMOVE", "Broker")], (2, 3)));
        assert!(
            run(false, &[("PERFY_RECONFIGURE", "0")], (-1, 3)),
            "\"0\" is a value"
        );
        // A reinstalled feature's action state is 5 (the engine's, scripts/dev/msi-truth-table.ps1).
        assert!(run(false, &[("REINSTALL", "ALL")], (5, 3)));
        // Allowed: an administrator's repair, change and removal with the data, the old product's removal in an
        // upgrade.
        assert!(!run(true, &[("REINSTALL", "ALL")], (5, 3)));
        assert!(!run(true, &[("PERFY_RECONFIGURE", "1")], (3, 2)));
        assert!(!run(
            true,
            &[("REMOVE", "ALL"), ("PERFY_PURGE", "1")],
            (2, 3)
        ));
        let upgrade = [
            ("REMOVE", "ALL"),
            (
                "UPGRADINGPRODUCTCODE",
                "{11111111-2222-4333-8444-555555555555}",
            ),
        ];
        assert!(!run(true, &upgrade, (2, 3)));
        // Regression (716, BC-2935): the same command line without AdminUser is a standard user's, not an upgrade's.
        assert!(run(false, &upgrade, (2, 3)));
        type Edit = fn(&mut Package);
        let variants: Vec<(&str, Edit)> = vec![
            // Regression (716): the exclusion a client can pass.
            ("PerfyRefuseStandardUserChange runs on", |p| {
                let c = condition_of("PerfyRefuseStandardUserChange").replace(
                    "NOT AdminUser AND ",
                    r#"NOT AdminUser AND NOT (UPGRADINGPRODUCTCODE AND REMOVE~="ALL") AND "#,
                );
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "PerfyRefuseStandardUserChange",
                    "Condition",
                    s(&c),
                );
            }),
            ("CustomAction: missing PerfyRefuseStandardUserChange", |p| {
                p.tables
                    .get_mut("CustomAction")
                    .unwrap()
                    .rows
                    .retain(|r| r[0] != s("PerfyRefuseStandardUserChange"));
            }),
            ("PerfyRefuseStandardUserChange runs on", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "PerfyRefuseStandardUserChange",
                    "Condition",
                    s("Installed AND NOT Privileged AND PERFY_RECONFIGURE"),
                );
            }),
            (
                "ControlCondition: missing PerfyMaintenanceDlg | Change | Disable | NOT AdminUser",
                |p| {
                    let t = p.tables.get_mut("ControlCondition").unwrap();
                    t.rows
                        .retain(|r| !(r[0] == s(MAINTENANCE_DIALOG) && r[1] == s("Change")));
                },
            ),
            // R475-F9: Remove offered to that user, whose removal the package always refuses.
            (
                "ControlCondition: missing PerfyMaintenanceDlg | Remove | Disable | NOT AdminUser",
                |p| {
                    let t = p.tables.get_mut("ControlCondition").unwrap();
                    t.rows
                        .retain(|r| !(r[0] == s(MAINTENANCE_DIALOG) && r[1] == s("Remove")));
                },
            ),
            // 735: Repair offered to that user, whose repair the package refuses too.
            (
                "ControlCondition: missing PerfyMaintenanceDlg | Repair | Disable | NOT AdminUser",
                |p| {
                    let t = p.tables.get_mut("ControlCondition").unwrap();
                    t.rows
                        .retain(|r| !(r[0] == s(MAINTENANCE_DIALOG) && r[1] == s("Repair")));
                },
            ),
        ];
        for (what, edit) in variants {
            let mut p = reviewed();
            edit(&mut p);
            let found = check(&p, EMPTY, EMPTY);
            assert!(
                found.iter().any(|f| f.contains(what)),
                "variant {what}: {found:#?}"
            );
        }
    }

    /// 486 (R475-F2 a): while rollback is disabled no commit action runs, so a removal that asks for the data's
    /// deletion would keep the data; it is refused. A removal without the purge (D-06), an upgrade's removal and a
    /// purge with rollback on are not.
    /// Regression (R475b-3): no AppSearch search reads a folder where a user can create a folder or a link (a search
    /// runs as LocalSystem in InstallExecuteSequence too and follows links); the earlier-data search of 485 read
    /// `C:\ProgramData\Perfy`.
    #[test]
    fn no_search_reads_a_folder_a_user_can_create() {
        for path in [
            r"C:\ProgramData\Perfy",
            r"c:\programdata\Perfy",
            r"[CommonAppDataFolder]Perfy",
            r"C:\Users\Public",
        ] {
            let mut p = reviewed();
            p.tables.get_mut("DrLocator").unwrap().rows.push(vec![
                s("PerfyEarlierDataDir"),
                Field::Null,
                s(path),
                Field::Int(0),
            ]);
            let found = check(&p, EMPTY, EMPTY);
            assert!(
                found.iter().any(|f| f.contains(&format!(
                    "DrLocator PerfyEarlierDataDir searches {path}, where a user can create"
                ))),
                "{path}: {found:#?}"
            );
        }
        let found = check(&reviewed(), EMPTY, EMPTY);
        assert!(
            !found.iter().any(|f| f.contains("where a user can create")),
            "{found:#?}"
        );
    }

    #[test]
    fn a_purge_is_refused_while_rollback_is_disabled() {
        // ICE03: the CustomAction Target column holds 255 characters (a first wording of 277 failed validation).
        for a in ACTIONS.iter().filter(|a| a.kind == ERROR_ACTION) {
            assert!(a.target.len() <= 255, "{}: {}", a.name, a.target.len());
        }
        let c = condition_of("PerfyRefusePurgeWithoutRollback");
        let run = |props: &[(&str, &str)]| {
            let mut s = cond::State::default();
            s.set("Installed", "00/00/0000");
            for (k, v) in props {
                s.set(k, v);
            }
            cond::eval(&c, &s).unwrap()
        };
        let purge = [("REMOVE", "ALL"), ("PERFY_PURGE", "1")];
        assert!(run(&[purge[0], purge[1], ("RollbackDisabled", "1")]));
        assert!(!run(&purge), "rollback on");
        assert!(
            !run(&[("REMOVE", "ALL"), ("RollbackDisabled", "1")]),
            "no purge"
        );
        assert!(
            !run(&[
                purge[0],
                purge[1],
                ("RollbackDisabled", "1"),
                (
                    "UPGRADINGPRODUCTCODE",
                    "{11111111-2222-4333-8444-555555555555}"
                )
            ]),
            "an upgrade's removal never purges"
        );
        type Edit = fn(&mut Package);
        let variants: Vec<(&str, Edit)> = vec![
            (
                "PerfyRefusePurgeWithoutRollback is not in InstallExecuteSequence",
                |p| {
                    let t = p.tables.get_mut("InstallExecuteSequence").unwrap();
                    t.rows
                        .retain(|r| r[0] != s("PerfyRefusePurgeWithoutRollback"));
                },
            ),
            // Regression (R475b-6): before InstallValidate, rollback disabled by InstallValidate was not seen.
            (
                "PerfyRefusePurgeWithoutRollback (1005) is not between InstallValidate (1400) and InstallInitialize",
                |p| {
                    set_cell(
                        p,
                        "InstallExecuteSequence",
                        "Action",
                        "PerfyRefusePurgeWithoutRollback",
                        "Sequence",
                        Field::Int(1005),
                    );
                },
            ),
            ("PerfyRefusePurgeWithoutRollback runs on", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "PerfyRefusePurgeWithoutRollback",
                    "Condition",
                    s(r#"REMOVE~="ALL" AND PERFY_PURGE="1""#),
                );
            }),
        ];
        for (what, edit) in variants {
            let mut p = reviewed();
            edit(&mut p);
            let found = check(&p, EMPTY, EMPTY);
            assert!(
                found.iter().any(|f| f.contains(what)),
                "variant {what}: {found:#?}"
            );
        }
    }

    /// 214 (review L1 and I1 of 211c): the standard user's guard compares each feature's action state with its
    /// installed state, so states other than local and absent (advertised 1, source 4) and a removal of Core alone
    /// are refused too, while a repair (action state equal to the installed one, or none) passes. 214b: an
    /// uninstall is refused with or without PERFY_PURGE (the engine runs a standard user's removal, MSI-T25).
    #[test]
    fn a_standard_users_guard_refuses_every_feature_state_change() {
        let c = condition_of("PerfyRefuseStandardUserChange");
        // (feature, action state, installed state) for one feature; the others keep no action.
        let run = |feature: &str, action: i32, installed: i32| {
            let mut s = cond::State::default();
            s.set("Installed", "00/00/0000");
            for f in ["Core", "FrameTiming", "Broker"] {
                s.installed.insert(f.into(), 3);
            }
            s.installed.insert(feature.into(), installed);
            s.action.insert(feature.into(), action);
            cond::eval(&c, &s).unwrap()
        };
        for f in ["Core", "FrameTiming", "Broker"] {
            assert!(run(f, 2, 3), "{f}: removal");
            assert!(run(f, 1, 3), "{f}: advertised");
            assert!(run(f, 4, 3), "{f}: run from source");
            assert!(run(f, 3, 2), "{f}: added");
            assert!(run(f, 1, 2), "{f}: added as advertised");
            assert!(run(f, 5, 3), "{f}: reinstalled (repair)");
            assert!(!run(f, 3, 3), "{f}: no change");
            assert!(!run(f, -1, 3), "{f}: no action");
            assert!(!run(f, -1, 2), "{f}: absent, no action");
        }
        // 214b: a standard user's uninstall of a Core-only product is refused, with or without PERFY_PURGE (the
        // engine runs it elevated: MSI-T25 of 0.1.982).
        let uninstall = |purge: bool| {
            let mut s = cond::State::default();
            s.set("Installed", "00/00/0000");
            s.set("REMOVE", "ALL");
            if purge {
                s.set("PERFY_PURGE", "1");
            }
            s.installed.insert("Core".into(), 3);
            s.action.insert("Core".into(), 2);
            cond::eval(&c, &s).unwrap()
        };
        assert!(uninstall(false), "a plain uninstall");
        assert!(uninstall(true), "an uninstall that deletes the data");
        // 214b (MSI-T25 of 0.1.993), 716, BC-2935: a client's UPGRADINGPRODUCTCODE is no upgrade, with REMOVE=ALL or
        // without it.
        for remove_all in [true, false] {
            let mut s = cond::State::default();
            s.set("Installed", "00/00/0000");
            s.set(
                "UPGRADINGPRODUCTCODE",
                "{11111111-2222-4333-8444-555555555555}",
            );
            if remove_all {
                s.set("REMOVE", "ALL");
                s.installed.insert("Core".into(), 3);
                s.action.insert("Core".into(), 2);
            } else {
                s.set("ADDLOCAL", "Broker");
                s.installed.insert("Broker".into(), 2);
                s.action.insert("Broker".into(), 3);
            }
            assert!(cond::eval(&c, &s).unwrap(), "REMOVE=ALL: {remove_all}");
        }
    }

    /// 716 (MSI-T25 of 0.3.485; 214c, the review of 214b, H1): a property evaluated after REMOVE keeps, adds or
    /// repairs one feature while REMOVE reads ALL. Where User Account Control is on the engine sets AdminUser for a
    /// standard user too, so such a run is refused for every user, with UPGRADINGPRODUCTCODE or without it; a real
    /// removal and the old product's removal in an upgrade set every installed feature absent and pass.
    #[test]
    fn a_removal_that_leaves_a_feature_is_refused_for_every_user() {
        let c = condition_of("PerfyRefuseMixedRemoval");
        assert!(c.len() <= 255, "ICE03: {} characters", c.len());
        // The action states of Core, Frame timing and the broker.
        let run = |remove: &str, admin: bool, upgrading: bool, states: [i32; 3]| {
            let mut s = cond::State::default();
            s.set("Installed", "00/00/0000");
            s.set("REMOVE", remove);
            if admin {
                s.set("AdminUser", "1");
            }
            if upgrading {
                s.set(
                    "UPGRADINGPRODUCTCODE",
                    "{11111111-2222-4333-8444-555555555555}",
                );
            }
            for (f, state) in ["Core", "FrameTiming", "Broker"].into_iter().zip(states) {
                s.action.insert(f.into(), state);
            }
            cond::eval(&c, &s).unwrap()
        };
        for (admin, upgrading) in [(false, false), (false, true), (true, false), (true, true)] {
            let who = format!("AdminUser {admin}, UPGRADINGPRODUCTCODE {upgrading}");
            for state in [1, 3, 4, 5] {
                assert!(
                    run("ALL", admin, upgrading, [2, 2, state]),
                    "the broker at {state}: {who}"
                );
                assert!(
                    run("all", admin, upgrading, [2, state, -1]),
                    "Frame timing at {state}: {who}"
                );
                assert!(
                    run("ALL", admin, upgrading, [state, 2, -1]),
                    "Core at {state}: {who}"
                );
            }
            assert!(!run("ALL", admin, upgrading, [2, 2, 2]), "removal: {who}");
            assert!(
                !run("ALL", admin, upgrading, [2, -1, -1]),
                "removal of Core alone installed: {who}"
            );
        }
        // Not a removal: a feature change and a repair are judged by the other guards.
        assert!(!run("FrameTiming", true, false, [-1, 2, -1]));
        assert!(!run("", true, false, [5, 5, 5]));
        type Edit = fn(&mut Package);
        let variants: Vec<(&str, Edit)> = vec![
            ("CustomAction: missing PerfyRefuseMixedRemoval", |p| {
                p.tables
                    .get_mut("CustomAction")
                    .unwrap()
                    .rows
                    .retain(|r| r[0] != s("PerfyRefuseMixedRemoval"));
            }),
            // Regression (716): the condition of 214c, which a standard user with AdminUser set passed.
            ("PerfyRefuseMixedRemoval runs on", |p| {
                let c = condition_of("PerfyRefuseMixedRemoval").replace(
                    r#"Installed AND REMOVE~="ALL""#,
                    "Installed AND NOT AdminUser AND UPGRADINGPRODUCTCODE",
                );
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "PerfyRefuseMixedRemoval",
                    "Condition",
                    s(&c),
                );
            }),
            ("PerfyRefuseMixedRemoval (1450) is not between", |p| {
                set_cell(
                    p,
                    "InstallExecuteSequence",
                    "Action",
                    "PerfyRefuseMixedRemoval",
                    "Sequence",
                    Field::Int(1450),
                );
            }),
        ];
        for (what, edit) in variants {
            let mut p = reviewed();
            edit(&mut p);
            let found = check(&p, EMPTY, EMPTY);
            assert!(
                found.iter().any(|f| f.contains(what)),
                "variant {what}: {found:#?}"
            );
        }
    }

    /// 214b (review L3 of 214), 716: the standard user's guard and the mixed removal's name every feature of the
    /// package, so a feature added later cannot be changed or kept without them noticing.
    #[test]
    fn both_guards_name_every_feature() {
        let c = condition_of("PerfyRefuseStandardUserChange");
        let p = reviewed();
        let features: Vec<String> = p
            .tables
            .get("Feature")
            .expect("Feature table")
            .rows
            .iter()
            .filter_map(|r| match &r[0] {
                Field::Str(name) => Some(name.clone()),
                _ => None,
            })
            .collect();
        assert!(features.len() >= 3, "{features:?}");
        let second = condition_of("PerfyRefuseMixedRemoval");
        for f in &features {
            let term = format!("(&{f}>0 AND &{f}<>!{f})");
            assert!(c.contains(&term), "missing {term}");
            let term = format!("(&{f}>0 AND &{f}<>2)");
            assert!(
                second.contains(&term),
                "the mixed removal's guard misses {term}"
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
                "ARPPRODUCTICON",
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

    /// Item 216: every text of the reviewed dialogs fits its control.
    #[test]
    fn every_dialog_text_fits_its_control() {
        let found = text_fit(&reviewed());
        assert!(found.is_empty(), "{found:#?}");
    }

    /// Item 216: the texts 0.1.995 clipped at 150 % (measured with DrawText on 2026-11-11), a push button label too
    /// wide, a control outside its dialog and an error message too long for the error dialog are each reported.
    #[test]
    fn a_text_that_does_not_fit_is_reported() {
        type Edit = fn(&mut Package);
        let variants: Vec<(&str, Edit)> = vec![
            ("control PerfySetupDlg/SensorsAmd needs 2 lines", |p| {
                set_cell(
                    p,
                    "Control",
                    "Control",
                    "SensorsAmd",
                    "Text",
                    s(
                        "Found: AMD's Ryzen Master Monitoring SDK (CPU temperature, power limits, per-core voltages).",
                    ),
                );
            }),
            ("control PerfySetupDlg/AmdMissing needs 4 lines", |p| {
                set_cell(
                    p,
                    "Control",
                    "Control",
                    "AmdMissing",
                    "Text",
                    s(
                        "Optional, AMD CPU sensors: to read the CPU temperature, power limits and per-core voltages, \
                       install AMD's Ryzen Master Monitoring SDK (AMD does not allow Perfy to include it), then turn \
                       on the hardware sensors service with Modify for Perfy in Settings > Apps. Perfy works without \
                       it.",
                    ),
                );
            }),
            ("control PerfySetupDlg/ReaderUser needs 3 lines", |p| {
                set_cell(
                    p,
                    "Control",
                    "Control",
                    "ReaderUser",
                    "Height",
                    Field::Int(32),
                );
            }),
            ("control PerfyMaintenanceDlg/Purge needs 2 lines", |p| {
                set_cell(
                    p,
                    "Control",
                    "Control",
                    "Purge",
                    "Text",
                    s(
                        "Also &delete Perfy's recorded data, its settings and its logs (C:\\ProgramData\\Perfy)",
                    ),
                );
            }),
            ("control PerfyMaintenanceDlg/Change needs 2 lines", |p| {
                set_cell(
                    p,
                    "Control",
                    "Control",
                    "Change",
                    "Text",
                    s("&Change Perfy's components"),
                );
            }),
            (
                "control PerfyMaintenanceDlg/Remove (15, 260, 110 x 17) leaves its 370 x 270 dialog",
                |p| {
                    set_cell(p, "Control", "Control", "Remove", "Y", Field::Int(260));
                },
            ),
            ("message of PerfyRefuseCoreRemoval needs", |p| {
                set_cell(
                    p,
                    "CustomAction",
                    "Action",
                    "PerfyRefuseCoreRemoval",
                    "Target",
                    s(&"Perfy's core feature cannot be removed on its own. ".repeat(9)),
                );
            }),
            // Item 237: the package's own 1611 message is measured in the error dialog too.
            ("error message 1611 needs", |p| {
                p.tables.get_mut("Error").unwrap().rows[0][1] =
                    s(&"Windows reports that some programs did not close. ".repeat(6));
            }),
        ];
        for (want, edit) in variants {
            let mut p = reviewed();
            edit(&mut p);
            let found = text_fit(&p);
            assert!(
                found.iter().any(|f| f.starts_with(want)),
                "{want}: {found:#?}"
            );
        }
    }

    /// Item 216: what a control shows is measured, not its source text.
    #[test]
    fn the_measured_text_is_the_shown_text() {
        assert_eq!(shown_text("&Install", false), ("Install".into(), false));
        assert_eq!(shown_text("A && B", false), ("A & B".into(), false));
        assert_eq!(shown_text("A & B", true), ("A & B".into(), false));
        assert_eq!(
            shown_text("{\\PerfyTitleFont}Install Perfy", true),
            ("Install Perfy".into(), true)
        );
        assert_eq!(
            shown_text("account: [LogonUser].", true),
            (format!("account: {PROPERTY_STAND_IN}."), false)
        );
        assert_eq!(
            shown_text("<a href=\"https://x\">Open the page</a>", true),
            ("Open the page".into(), false)
        );
    }
}
