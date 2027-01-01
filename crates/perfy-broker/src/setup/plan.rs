//! What the installer must leave on the machine (architecture.md §3.1, §4, §7.4; threat model §9.1 and §9.3),
//! as constants shared by the custom actions, their tests and the MSI table lint.
//!
//! Every SID is literal; no account or group name appears. The paths are the fixed layout the collector uses
//! (`perfy-collector/src/layout.rs` and its start checks): the custom actions never take a path from
//! `CustomActionData`, they compare the setter's value with these and fail the install on a difference.

use perfy_win::sddl::SecurityDescriptor;
use perfy_win::secdesc::{self, Ace};
use perfy_win::svcsetup::{FailureAction, ServiceSettings};

/// The collector service.
pub const SERVICE: &str = "Perfy";
/// The optional LocalSystem broker service (Broker feature).
pub const BROKER: &str = "PerfyBroker";
/// `NT SERVICE\Perfy` (derived from the service name).
pub const SERVICE_SID: &str = "S-1-5-80-571165717-1733123474-1306267671-3442470543-793156743";
pub const SYSTEM: &str = "S-1-5-18";
pub const ADMINISTRATORS: &str = "S-1-5-32-544";
pub const USERS: &str = "S-1-5-32-545";
/// Performance Monitor Users: always.
pub const GROUP_MONITOR: &str = "S-1-5-32-558";
/// Performance Log Users: with FrameTiming only.
pub const GROUP_LOG: &str = "S-1-5-32-559";

/// The data tree.
pub const PROGRAMDATA_ROOT: &str = r"C:\ProgramData\Perfy";
/// The install folder (INSTALLFOLDER, with its trailing backslash as the engine formats it).
pub const INSTALL_DIR: &str = r"C:\Program Files\Perfy\";
/// `HKLM\SOFTWARE\Perfy` and the journal subkey.
pub const PERFY_KEY: &str = r"SOFTWARE\Perfy";
pub const SETUP_SUBKEY: &str = "Setup";
pub const READER_VALUE: &str = "ReaderSid";
pub const JOURNAL_VALUE: &str = "Journal";
/// The broker's SDK folder setting in `HKLM\SOFTWARE\Perfy` (`broker/settings.rs` reads it through the checked
/// key handle; `REG_SZ`, the SDK's `bin` folder), written by `PerfyBrokerOn` from the property `RMSDK_DIR`.
pub const RMSDK_DIR_VALUE: &str = "RmsdkDir";
/// The only value `RMSDK_DIR` may have: the `bin` folder of the allow-listed Ryzen Master Monitoring SDK build,
/// as pinned in the audited step script (`scripts/admin/steps/rm-probe.ps1`, `SdkDir`; kept equal by the test
/// `the_sdk_folder_is_the_audited_pin`). Anything else fails the install (SG3b-10): the property is public and
/// not secure, so only an administrator's install or feature change can pass it, and the custom action
/// accepts no other folder.
pub const RMSDK_DIR: &str = r"C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin";
/// The broker's PawnIO folder setting in `HKLM\SOFTWARE\Perfy` (`broker/settings.rs` reads it through the checked
/// key handle; `REG_SZ`), written by `PerfyBrokerOn` from the property `PAWNIO_DIR` (M9.12, DEC-105).
pub const PAWNIO_DIR_VALUE: &str = "PawnioDir";
/// The broker's safety marks (`broker::settings::RMSDK_DISABLED_VALUE` and `PAWNIO_DISABLED_VALUE`): kept "until an
/// administrator deletes the value", by a feature removal and, since 484 (R475-F4), by a real uninstall, which
/// deletes every other value and subkey of [`PERFY_KEY`] and the key only when no mark remains.
pub const SAFETY_MARKS: [&str; 2] = ["RmsdkDisabled", "PawnioDisabled"];
/// The only value `PAWNIO_DIR` may have: the folder where the user installed PawnIO 2.2.0, as pinned in
/// `perfy-broker` `broker::pins` and recorded in docs/security/dependencies.md §11.2. Unlike `RMSDK_DIR` the
/// property is optional: without it the broker runs without PawnIO.
pub const PAWNIO_DIR: &str = r"C:\Program Files\PawnIO";
/// The profile list, where a reader account must have an entry.
pub const PROFILE_LIST: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList";

/// The service rights of [threat model §9.1]: SYSTEM query, start, stop, interrogate; Administrators full;
/// interactive users and services query configuration and status and read the descriptor.
pub const SERVICE_SDDL: &str = "D:(A;;CCLCSWRPWPDTLOCRRC;;;S-1-5-18)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;S-1-5-32-544)(A;;CCLCLORC;;;S-1-5-4)(A;;CCLCLORC;;;S-1-5-6)";

/// `HKLM\SOFTWARE\Perfy`: SYSTEM and Administrators full control, Users and the service read.
pub fn key_sddl() -> String {
    format!(
        "D:P(A;CI;KA;;;{SYSTEM})(A;CI;KA;;;{ADMINISTRATORS})(A;CI;KR;;;{USERS})(A;CI;KR;;;{SERVICE_SID})"
    )
}

/// Restart after 5 s, 30 s and 60 s; reset after one day.
pub const RESTART_DELAYS_MS: [u32; 3] = [5_000, 30_000, 60_000];
pub const RESET_PERIOD_S: u32 = 86_400;
pub const PRESHUTDOWN_MS: u32 = 10_000;
pub const REQUIRED_PRIVILEGES: [&str; 1] = ["SeChangeNotifyPrivilege"];

/// `SERVICE_SID_TYPE_UNRESTRICTED`.
pub const SID_TYPE: u32 = 1;

/// The expected configuration of one service, compared field by field with what the SCM reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expected {
    pub name: &'static str,
    pub binary_path: String,
    pub account: &'static str,
    pub start_type: u32,
}

impl Expected {
    /// `Perfy`: own process, automatic start, `--service` (DEC-82), `NT SERVICE\Perfy`.
    pub fn collector() -> Expected {
        Expected {
            name: SERVICE,
            binary_path: format!("\"{INSTALL_DIR}perfy-collector.exe\" --service"),
            account: r"NT SERVICE\Perfy",
            start_type: 2,
        }
    }

    /// `PerfyBroker`: LocalSystem, automatic start (the collector connects to it and never starts it),
    /// `--service` (M4b.2 service mode).
    pub fn broker() -> Expected {
        Expected {
            name: BROKER,
            binary_path: format!("\"{INSTALL_DIR}perfy-broker.exe\" --service"),
            account: "LocalSystem",
            start_type: 2,
        }
    }
}

/// The ACEs of an SDDL text (an internal constant, so a failure here is a programming error reported as a
/// mismatch, never a panic).
pub fn aces_of(sddl: &str) -> Option<Vec<Ace>> {
    let sd = SecurityDescriptor::from_sddl(sddl).ok()?;
    secdesc::parse(sd.bytes())?.dacl
}

/// Every difference between `got` and `expected` (empty when the service is configured as designed).
pub fn settings_problems(got: &ServiceSettings, expected: &Expected) -> Vec<String> {
    let mut out = Vec::new();
    let mut differ = |what: &str, ok: bool, detail: String| {
        if !ok {
            out.push(format!("{}: {what} is {detail}", expected.name));
        }
    };
    differ("the type", got.kind == 0x10, format!("{:#x}", got.kind));
    differ(
        "the start type",
        got.start_type == expected.start_type,
        got.start_type.to_string(),
    );
    differ(
        "the error control",
        got.error_control == 1,
        got.error_control.to_string(),
    );
    differ(
        "the command line",
        got.binary_path.eq_ignore_ascii_case(&expected.binary_path),
        format!("{:?}", got.binary_path),
    );
    differ(
        "the account",
        got.account.eq_ignore_ascii_case(expected.account),
        format!("{:?}", got.account),
    );
    differ(
        "delayed auto-start",
        !got.delayed_auto_start,
        "on".to_owned(),
    );
    differ(
        "the required privileges",
        got.required_privileges == REQUIRED_PRIVILEGES,
        format!("{:?}", got.required_privileges),
    );
    differ(
        "the SID type",
        got.sid_type == SID_TYPE,
        got.sid_type.to_string(),
    );
    differ(
        "the preshutdown timeout",
        got.preshutdown_ms == PRESHUTDOWN_MS,
        got.preshutdown_ms.to_string(),
    );
    let restart: Vec<FailureAction> = RESTART_DELAYS_MS
        .iter()
        .map(|&delay_ms| FailureAction { kind: 1, delay_ms })
        .collect();
    let f = &got.failure_actions;
    differ(
        "the failure actions",
        f.actions == restart
            && f.reset_period_s == RESET_PERIOD_S
            && f.reboot_message.is_empty()
            && f.command.is_empty(),
        format!("{f:?}"),
    );
    differ(
        "the failure-actions flag",
        got.failure_actions_on_non_crash,
        "off".to_owned(),
    );
    let expected_dacl = aces_of(SERVICE_SDDL);
    differ(
        "the service DACL",
        expected_dacl.is_some() && got.dacl.dacl == expected_dacl,
        format!("{:?}", got.dacl.dacl),
    );
    out
}

/// What the rollback of a removal finds under the name of one of Perfy's services (item 732).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Record {
    /// Windows Installer's basic record: it created the deleted service again from what CreateService takes, so the
    /// required privileges, the SID type, the preshutdown timeout and the failure actions are missing.
    Basic,
    /// The service was not deleted, or its settings are back: nothing to do.
    Complete,
    /// Not the service Perfy installs: why. It is never changed.
    Foreign(String),
}

/// Which [`Record`] `got` is. A service is Perfy's only with the program in the install folder, the command line, the
/// account and the type that the package gives it. The sign of a basic record is an empty list of required privileges:
/// every Perfy package sets one, so a service that has a list keeps all its settings, also those of another version.
pub fn record_of(got: &ServiceSettings, expected: &Expected) -> Record {
    if !got.binary_path.eq_ignore_ascii_case(&expected.binary_path) {
        return Record::Foreign(format!("its command line is {:?}", got.binary_path));
    }
    if !got.account.eq_ignore_ascii_case(expected.account) {
        return Record::Foreign(format!("its account is {:?}", got.account));
    }
    if got.kind != 0x10 {
        return Record::Foreign(format!("its type is {:#x}", got.kind));
    }
    if got.required_privileges.is_empty() {
        Record::Basic
    } else {
        Record::Complete
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
pub(crate) mod tests {
    use super::*;
    use perfy_win::secdesc::Descriptor;
    use perfy_win::svcsetup::FailureActions;

    /// The settings the installer must produce for `expected`.
    pub(crate) fn designed(expected: &Expected) -> ServiceSettings {
        ServiceSettings {
            kind: 0x10,
            start_type: expected.start_type,
            error_control: 1,
            binary_path: expected.binary_path.clone(),
            account: expected.account.to_owned(),
            delayed_auto_start: false,
            required_privileges: vec!["SeChangeNotifyPrivilege".to_owned()],
            sid_type: 1,
            preshutdown_ms: 10_000,
            failure_actions: FailureActions {
                reset_period_s: 86_400,
                reboot_message: String::new(),
                command: String::new(),
                actions: RESTART_DELAYS_MS
                    .iter()
                    .map(|&delay_ms| FailureAction { kind: 1, delay_ms })
                    .collect(),
            },
            failure_actions_on_non_crash: true,
            dacl: Descriptor {
                owner: None,
                dacl: aces_of(SERVICE_SDDL),
            },
        }
    }

    /// `expected` as Windows Installer's rollback creates it again (measured with 0.3.485, item 727): the values of
    /// CreateService and the permissions, nothing of `ChangeServiceConfig2W`.
    pub(crate) fn basic(expected: &Expected) -> ServiceSettings {
        ServiceSettings {
            required_privileges: Vec::new(),
            sid_type: 0,
            preshutdown_ms: 180_000,
            failure_actions: FailureActions {
                reset_period_s: 0,
                reboot_message: String::new(),
                command: String::new(),
                actions: Vec::new(),
            },
            failure_actions_on_non_crash: false,
            ..designed(expected)
        }
    }

    /// Item 732: only a service with Perfy's program, command line, account and type is Perfy's, and only one
    /// without a list of required privileges is the basic record.
    #[test]
    fn only_perfys_service_without_privileges_is_a_basic_record() {
        for expected in [Expected::collector(), Expected::broker()] {
            assert_eq!(record_of(&basic(&expected), &expected), Record::Basic);
            assert_eq!(record_of(&designed(&expected), &expected), Record::Complete);
            // Another version's settings are its own.
            let mut other = designed(&expected);
            other.required_privileges = vec!["SeOtherPrivilege".to_owned()];
            other.failure_actions.actions.clear();
            assert_eq!(record_of(&other, &expected), Record::Complete);
            let paths = [
                r#""C:\Users\x\perfy-collector.exe" --service"#,
                r#""C:\Program Files\Perfy\other.exe" --service"#,
                r"C:\Program Files\Perfy\perfy-collector.exe --service",
                "",
            ];
            for path in paths {
                let mut s = basic(&expected);
                s.binary_path = path.to_owned();
                assert!(
                    matches!(record_of(&s, &expected), Record::Foreign(why) if why.contains("command line")),
                    "{path}"
                );
            }
            let mut s = basic(&expected);
            s.account = r".\somebody".to_owned();
            assert!(
                matches!(record_of(&s, &expected), Record::Foreign(why) if why.contains("account"))
            );
            let mut s = basic(&expected);
            s.kind = 0x20;
            assert!(
                matches!(record_of(&s, &expected), Record::Foreign(why) if why.contains("type"))
            );
        }
    }

    #[test]
    fn the_designed_settings_pass_and_each_deviation_is_named() {
        for expected in [Expected::collector(), Expected::broker()] {
            let good = designed(&expected);
            assert!(settings_problems(&good, &expected).is_empty());
            let mut cases: Vec<(&str, ServiceSettings)> = Vec::new();
            let mut s = good.clone();
            s.required_privileges
                .push("SeImpersonatePrivilege".to_owned());
            cases.push(("privileges", s));
            let mut s = good.clone();
            s.required_privileges.clear();
            cases.push(("privileges", s));
            let mut s = good.clone();
            s.sid_type = 3;
            cases.push(("SID type", s));
            let mut s = good.clone();
            s.failure_actions.command = r"C:\x.exe".to_owned();
            cases.push(("failure actions", s));
            let mut s = good.clone();
            s.failure_actions.actions.pop();
            cases.push(("failure actions", s));
            let mut s = good.clone();
            s.failure_actions_on_non_crash = false;
            cases.push(("flag", s));
            let mut s = good.clone();
            s.binary_path = r"C:\Users\x\perfy-collector.exe --service".to_owned();
            cases.push(("command line", s));
            let mut s = good.clone();
            s.account = "LocalSystem".to_owned();
            if expected.name == SERVICE {
                cases.push(("account", s));
            }
            let mut s = good.clone();
            s.dacl.dacl = aces_of("D:(A;;CCLCSWRPWPDTLOCRRC;;;S-1-5-18)(A;;RPWP;;;S-1-5-11)");
            cases.push(("DACL", s));
            let mut s = good.clone();
            s.preshutdown_ms = 0;
            cases.push(("preshutdown", s));
            let mut s = good.clone();
            s.start_type = 4;
            cases.push(("start type", s));
            for (what, settings) in cases {
                let found = settings_problems(&settings, &expected);
                assert_eq!(found.len(), 1, "{what}: {found:?}");
                assert!(found[0].contains(what), "{what}: {found:?}");
            }
        }
    }

    /// SG3b-10: the one SDK folder the installer accepts is the folder the user pinned for the allow-listed
    /// SDK build in the audited step script (the same script `broker::pins` is checked against).
    #[test]
    fn the_sdk_folder_is_the_audited_pin() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../scripts/admin/steps/rm-probe.ps1");
        let script = std::fs::read_to_string(path).unwrap();
        let pinned = script
            .lines()
            .map(str::trim)
            .find_map(|l| {
                let (key, value) = l.split_once('=')?;
                (key.trim() == "SdkDir").then(|| value.trim().trim_matches('\'').to_owned())
            })
            .expect("SdkDir in the pin block");
        assert_eq!(pinned, RMSDK_DIR);
        assert!(RMSDK_DIR.ends_with("\\bin") && !RMSDK_DIR.contains(['[', '%', ';', '=']));
    }

    #[test]
    fn descriptors_use_literal_sids_only() {
        for sddl in [SERVICE_SDDL.to_owned(), key_sddl()] {
            assert!(aces_of(&sddl).is_some_and(|a| !a.is_empty()), "{sddl}");
            for alias in [";SY)", ";BA)", ";IU)", ";SU)", ";BU)", "[", "%", "<"] {
                assert!(!sddl.contains(alias), "{sddl} contains {alias}");
            }
        }
    }
}
