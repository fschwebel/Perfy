//! The broker's admin-only settings (security-architecture.md §4 step 3, gate item SG3b-10): the SDK folder
//! comes only from here, never from an environment variable (`AMDRMSDKPATH` is never read). The same holds for
//! the PawnIO folder `PawnioDir` and its disabled state `PawnioDisabled` (M9.6).
//!
//! Both values live in `HKLM\SOFTWARE\Perfy`, the key the installer creates with an admin-only descriptor
//! (architecture.md §4): `RmsdkDir` (`REG_SZ`, the SDK's `bin` folder; written by the installer's custom action
//! from `RMSDK_DIR`) and `RmsdkDisabled` (`REG_SZ`, written by the broker when the SDK changed a service: it
//! keeps the source disabled until an administrator deletes the value). Each is read through the handle whose
//! descriptor was checked (`perfy_win::reg::hklm_key_strings`): owner SYSTEM or Administrators and no other
//! trustee with a write right (BC-70), so a standard user can neither point the helper at another folder nor
//! re-enable a disabled SDK. Each folder value must also be its pinned folder ([`super::pins::RMSDK_DIR`],
//! [`super::pins::PAWNIO_DIR`]), the only value the installer writes (SG5-F15): the broker does not rely on the
//! installer's check.

use perfy_model::config::{Config, Vendor, VendorMode};
use perfy_win::regsetup::Hive;

/// The service's configuration file (architecture.md §4), which the collector reads too; the broker reads its
/// switches `[vendors] rmsdk` and `pawnio` (item 499, [`vendor_switch`]).
pub const CONFIG_FILE: &str = r"C:\ProgramData\Perfy\config.toml";

/// The switch of `vendor` in the configuration file `path`, read only when `trusted` alone may change the file
/// ([`perfy_win::fsobj::read_trusted`], the collector's check, TM-42): [`VendorMode::Auto`] when the file does not
/// exist; an error naming the file when it is refused or rejected (a rejected one with the line and column).
pub fn vendor_switch(path: &str, trusted: &[&str], vendor: Vendor) -> Result<VendorMode, String> {
    let max = perfy_model::toml_subset::MAX_INPUT_BYTES;
    let Some(bytes) = perfy_win::fsobj::read_trusted(path, trusted, max)? else {
        return Ok(VendorMode::Auto);
    };
    Config::parse(&bytes)
        .map(|config| config.vendors.mode(vendor))
        .map_err(|e| format!("{path}: {e}"))
}

/// The admin-only settings key.
pub const SETTINGS_KEY: &str = r"SOFTWARE\Perfy";
/// The SDK folder (the SDK's `bin` folder).
pub const RMSDK_DIR_VALUE: &str = "RmsdkDir";
/// Set by the broker after an SDK side effect; deleted by an administrator to re-enable the SDK.
pub const RMSDK_DISABLED_VALUE: &str = "RmsdkDisabled";
/// The PawnIO folder (M9.6; written by the installer's custom action from `PAWNIO_DIR`).
pub const PAWNIO_DIR_VALUE: &str = "PawnioDir";
/// Set by the broker after a side effect of the PawnIO helper; deleted by an administrator to re-enable it.
pub const PAWNIO_DISABLED_VALUE: &str = "PawnioDisabled";
/// Longest text written to `RmsdkDisabled` or `PawnioDisabled`.
pub const MAX_DISABLED_TEXT: usize = 512;

/// The single string of a settings value read with its key's descriptor: `Ok(None)` when the key or the
/// value is missing; an error when the key is not admin-only or the value is not one non-empty string.
pub fn admin_only_value(
    found: perfy_win::Result<Option<perfy_win::reg::KeyStrings>>,
    name: &str,
) -> Result<Option<String>, String> {
    let found = found.map_err(|e| format!(r"HKLM\{SETTINGS_KEY}: {e}"))?;
    let Some(perfy_win::reg::KeyStrings { descriptor, value }) = found else {
        return Ok(None);
    };
    let parsed = perfy_win::secdesc::parse(&descriptor)
        .ok_or_else(|| format!(r"HKLM\{SETTINGS_KEY}: malformed security descriptor"))?;
    perfy_win::secdesc::key_writable_only_by(
        &parsed,
        &[
            perfy_win::secdesc::SYSTEM,
            perfy_win::secdesc::ADMINISTRATORS,
        ],
    )
    .map_err(|p| format!(r"HKLM\{SETTINGS_KEY} is not admin-only: {p}"))?;
    match value.as_deref() {
        None => Ok(None),
        Some([one]) if !one.trim().is_empty() => Ok(Some(one.trim().to_owned())),
        Some(_) => Err(format!(
            r"HKLM\{SETTINGS_KEY} {name}: not one non-empty string"
        )),
    }
}

/// The SDK folder from the admin-only settings: `Ok(None)` when it is not configured.
pub fn rmsdk_dir() -> Result<Option<String>, String> {
    rmsdk_setting(perfy_win::reg::hklm_key_strings(
        SETTINGS_KEY,
        RMSDK_DIR_VALUE,
    ))
}

/// [`rmsdk_dir`] from the key's descriptor and value: a plain local `bin` folder that is the pinned one.
fn rmsdk_setting(
    found: perfy_win::Result<Option<perfy_win::reg::KeyStrings>>,
) -> Result<Option<String>, String> {
    let dir = admin_only_value(found, RMSDK_DIR_VALUE)?;
    if let Some(d) = &dir {
        check_sdk_dir(d)
            .and_then(|()| check_pinned_dir(d, super::pins::RMSDK_DIR))
            .map_err(|e| format!(r"HKLM\{SETTINGS_KEY} {RMSDK_DIR_VALUE}: {e}"))?;
    }
    Ok(dir)
}

/// The PawnIO folder from the admin-only settings (M9.6): `Ok(None)` when it is not configured.
pub fn pawnio_dir() -> Result<Option<String>, String> {
    pawnio_setting(perfy_win::reg::hklm_key_strings(
        SETTINGS_KEY,
        PAWNIO_DIR_VALUE,
    ))
}

/// [`pawnio_dir`] from the key's descriptor and value: a plain local folder that is the pinned one.
fn pawnio_setting(
    found: perfy_win::Result<Option<perfy_win::reg::KeyStrings>>,
) -> Result<Option<String>, String> {
    let dir = admin_only_value(found, PAWNIO_DIR_VALUE)?;
    if let Some(d) = &dir {
        check_local_dir(d)
            .and_then(|()| check_pinned_dir(d, super::pins::PAWNIO_DIR))
            .map_err(|e| format!(r"HKLM\{SETTINGS_KEY} {PAWNIO_DIR_VALUE}: {e}"))?;
    }
    Ok(dir)
}

/// A folder setting must be its pinned folder (compared without case; a trailing backslash or another spelling
/// is refused). SG5-F15, BC-70.
fn check_pinned_dir(text: &str, pinned: &str) -> Result<(), String> {
    if text.eq_ignore_ascii_case(pinned) {
        Ok(())
    } else {
        Err(format!("the folder is not the pinned folder {pinned}"))
    }
}

/// Where the "disabled after a side effect" state of the SDK is kept.
pub trait DisabledStore: Send {
    /// The recorded reason, if the SDK is disabled. An error is treated as disabled by the caller.
    fn disabled(&mut self) -> Result<Option<String>, String>;
    /// Records that the SDK is disabled, with the reason.
    fn disable(&mut self, why: &str) -> Result<(), String>;
}

/// The text written for `effects`: printable ASCII, at most [`MAX_DISABLED_TEXT`] characters.
pub fn disabled_text(effects: &[String]) -> String {
    let text = format!(
        "UnexpectedSideEffect: {} side effect(s): {}",
        effects.len(),
        effects.join("; ")
    );
    text.chars()
        .map(|c| if (' '..='~').contains(&c) { c } else { '?' })
        .take(MAX_DISABLED_TEXT)
        .collect()
}

/// The production store: `RmsdkDisabled` in `HKLM\SOFTWARE\Perfy`, read through the checked handle. Tests use
/// a `Software\perfy-test-<id>` key of the current user's hive (read without the descriptor check, which
/// a user's own key cannot pass).
pub struct RegistryStore {
    pub hive: Hive,
    pub subkey: String,
    /// The value: `RmsdkDisabled` or `PawnioDisabled`.
    pub value: &'static str,
}

impl RegistryStore {
    pub fn production() -> RegistryStore {
        RegistryStore::production_of(RMSDK_DISABLED_VALUE)
    }

    /// The production store of the disabled-state value `value`.
    pub fn production_of(value: &'static str) -> RegistryStore {
        RegistryStore {
            hive: Hive::LocalMachine,
            subkey: SETTINGS_KEY.to_owned(),
            value,
        }
    }
}

impl DisabledStore for RegistryStore {
    fn disabled(&mut self) -> Result<Option<String>, String> {
        match self.hive {
            Hive::LocalMachine => admin_only_value(
                perfy_win::reg::hklm_key_strings(&self.subkey, self.value),
                self.value,
            ),
            Hive::CurrentUser => {
                perfy_win::regsetup::read_strings(self.hive, &self.subkey, self.value)
                    .map(|v| v.and_then(|v| v.into_iter().next()))
                    .map_err(|e| e.to_string())
            }
        }
    }

    fn disable(&mut self, why: &str) -> Result<(), String> {
        let key = perfy_win::regsetup::open_key(self.hive, &self.subkey)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("the settings key {} does not exist", self.subkey))?;
        perfy_win::regsetup::set_string(&key, self.value, why).map_err(|e| e.to_string())
    }
}

/// A store that lives as long as the process (console host).
#[derive(Default)]
pub struct MemoryStore(pub Option<String>);

impl DisabledStore for MemoryStore {
    fn disabled(&mut self) -> Result<Option<String>, String> {
        Ok(self.0.clone())
    }
    fn disable(&mut self, why: &str) -> Result<(), String> {
        self.0 = Some(why.to_owned());
        Ok(())
    }
}

/// A plain absolute drive path without `.`/`..` components, empty components, a trailing separator or
/// characters Win32 reinterprets (the rule of `rm_probe`'s `--sdk-dir`, BC-74).
fn plain_syntax(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() > 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && b[2] == b'\\'
        && !text.ends_with('\\')
        && text[3..]
            .split('\\')
            .all(|p| !p.is_empty() && p != "." && p != ".." && !p.ends_with([' ', '.']))
        && !text[2..]
            .chars()
            .any(|c| c < ' ' || matches!(c, '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
}

/// Checks a vendor folder (the PawnIO folder, the modules folder): a plain absolute path on a local drive.
pub fn check_local_dir(text: &str) -> Result<(), String> {
    if text.len() > 260 || !plain_syntax(text) {
        return Err("the folder must be a plain absolute path".to_owned());
    }
    perfy_win::netpath::check(text).map_err(|e| format!("the folder is not local: {e}"))
}

/// Checks the SDK folder: the SDK's `bin` folder (it holds `Device.dll` and `Platform.dll`, SG1A-F02), as a
/// plain absolute path on a local drive (checked last, so only a plain path reaches `GetDriveTypeW`).
pub fn check_sdk_dir(text: &str) -> Result<(), String> {
    if text.len() > 260 || !plain_syntax(text) {
        return Err("the SDK folder must be a plain absolute path".to_owned());
    }
    let leaf = text.rsplit('\\').next().unwrap_or("");
    if !leaf.eq_ignore_ascii_case("bin") {
        return Err("the SDK folder must be the SDK's bin folder (ending in \\bin)".to_owned());
    }
    perfy_win::netpath::check(text).map_err(|e| format!("the SDK folder is not local: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plain_local_bin_folder_is_an_sdk_folder() {
        assert_eq!(
            check_sdk_dir(r"C:\Program Files\AMD\RyzenMasterMonitoringSDK\bin"),
            Ok(())
        );
        assert_eq!(check_sdk_dir(r"C:\SDK\BIN"), Ok(()));
        for bad in [
            r"C:\Program Files\AMD\RyzenMasterMonitoringSDK",
            r"C:\SDK\bin\",
            r"C:\SDK\..\bin",
            r"C:\SDK\.\bin",
            r"C:\SDK\\bin",
            r"relative\bin",
            r"\\server\share\bin",
            r"\\?\C:\SDK\bin",
            r"C:/SDK/bin",
            r"C:\SDK\bin-x",
            r"C:\SD?K\bin",
            "C:\\SDK\u{1}\\bin",
            r"C:\SDK \bin",
            "",
        ] {
            assert!(check_sdk_dir(bad).is_err(), "{bad:?}");
        }
        assert!(check_sdk_dir(&format!(r"C:\{}\bin", "a".repeat(300))).is_err());
    }

    fn key(
        sddl: &str,
        value: Option<Vec<&str>>,
    ) -> perfy_win::Result<Option<perfy_win::reg::KeyStrings>> {
        let sd = perfy_win::sddl::SecurityDescriptor::from_sddl(sddl).unwrap();
        Ok(Some(perfy_win::reg::KeyStrings {
            descriptor: sd.bytes().to_vec(),
            value: value.map(|v| v.into_iter().map(str::to_owned).collect()),
        }))
    }

    const ADMIN_ONLY: &str =
        "O:S-1-5-32-544D:P(A;CI;KA;;;S-1-5-18)(A;CI;KA;;;S-1-5-32-544)(A;CI;KR;;;S-1-5-32-545)";

    /// SG3b-10, BC-70: a settings value counts only from an admin-only key; a missing key or value is
    /// "not configured".
    #[test]
    fn settings_values_come_only_from_an_admin_only_key() {
        assert_eq!(
            admin_only_value(key(ADMIN_ONLY, Some(vec![r" C:\SDK\bin "])), "v"),
            Ok(Some(r"C:\SDK\bin".to_owned()))
        );
        assert_eq!(admin_only_value(key(ADMIN_ONLY, None), "v"), Ok(None));
        assert_eq!(admin_only_value(Ok(None), "v"), Ok(None));
        let user_writable =
            "O:S-1-5-32-544D:P(A;CI;KA;;;S-1-5-18)(A;CI;KA;;;S-1-5-32-544)(A;CI;KW;;;S-1-5-32-545)";
        let e = admin_only_value(key(user_writable, Some(vec!["x"])), "v").unwrap_err();
        assert!(e.contains("not admin-only"), "{e}");
        let user_owned = "O:S-1-5-21-1-2-3-1001D:P(A;CI;KA;;;S-1-5-18)";
        assert!(admin_only_value(key(user_owned, Some(vec!["x"])), "v").is_err());
        for bad in [vec![], vec![""], vec!["a", "b"]] {
            assert!(admin_only_value(key(ADMIN_ONLY, Some(bad)), "v").is_err());
        }
        assert!(admin_only_value(Err(perfy_win::Error::last("RegOpenKeyExW")), "v").is_err());
    }

    /// M9.6: a vendor folder is a plain absolute local path (no `bin` leaf needed).
    #[test]
    fn a_vendor_folder_is_a_plain_local_path() {
        assert_eq!(check_local_dir(r"C:\Program Files\PawnIO"), Ok(()));
        for bad in [
            r"\\server\share\PawnIO",
            r"C:\P\..\x",
            r"C:\P\",
            "relative",
            r"C:/P",
        ] {
            assert!(check_local_dir(bad).is_err(), "{bad:?}");
        }
        match pawnio_dir() {
            Ok(None) => {}
            Ok(Some(dir)) => assert!(dir.eq_ignore_ascii_case(super::super::pins::PAWNIO_DIR)),
            Err(e) => assert!(e.contains(r"HKLM\SOFTWARE\Perfy"), "{e}"),
        }
    }

    /// SG5-F15 (BC-70): the service takes only the pinned folders from its settings, whatever another plain local
    /// folder an administrator or a later writer put there; the pinned ones pass in any letter case.
    #[test]
    fn a_setting_folder_must_be_the_pinned_one() {
        use super::super::pins::{PAWNIO_DIR, RMSDK_DIR};
        let one = |v: &str| key(ADMIN_ONLY, Some(vec![v]));
        assert_eq!(
            pawnio_setting(one(PAWNIO_DIR)),
            Ok(Some(PAWNIO_DIR.to_owned()))
        );
        assert!(pawnio_setting(one(&PAWNIO_DIR.to_ascii_uppercase())).is_ok());
        assert_eq!(pawnio_setting(key(ADMIN_ONLY, None)), Ok(None));
        for bad in [
            r"C:\PawnIO",
            r"C:\Program Files\PawnIO2",
            r"D:\Program Files\PawnIO",
        ] {
            let e = pawnio_setting(one(bad)).unwrap_err();
            assert!(e.contains("not the pinned folder"), "{bad}: {e}");
        }
        assert!(pawnio_setting(one(r"C:\Program Files\PawnIO\")).is_err());
        assert_eq!(
            rmsdk_setting(one(RMSDK_DIR)),
            Ok(Some(RMSDK_DIR.to_owned()))
        );
        let e = rmsdk_setting(one(r"C:\SDK\bin")).unwrap_err();
        assert!(e.contains("not the pinned folder"), "{e}");
    }

    /// The real key of this machine: missing or admin-only; if it holds an SDK folder, that folder is plain.
    #[test]
    fn the_machine_setting_reads_without_error_or_is_refused_with_a_reason() {
        match rmsdk_dir() {
            Ok(None) => {}
            Ok(Some(dir)) => assert!(dir.eq_ignore_ascii_case(super::super::pins::RMSDK_DIR)),
            Err(e) => assert!(e.contains(r"HKLM\SOFTWARE\Perfy"), "{e}"),
        }
    }

    /// Item 499: a source's switch comes only from a `config.toml` that only the trusted accounts may change (the
    /// collector's check, TM-42; the test user, not elevated, stands in for Administrators): a missing file is
    /// `auto`, the other vendor's switch does not count, and a file another trustee may write, owned by someone else,
    /// linked under the name or rejected is an error that names the file.
    #[test]
    fn a_vendor_switch_comes_only_from_an_admin_only_config_file() {
        let token = perfy_win::process::token_dump().unwrap();
        assert!(
            !token.elevated,
            "the test user stands in for Administrators"
        );
        let me = token.user;
        let trusted = [perfy_win::secdesc::SYSTEM, me.as_str()];
        let dir = perfy_testkit::TestDir::new("broker-vendor-switch");
        let admin_only = format!("O:{me}D:P(A;;FA;;;S-1-5-18)(A;;FA;;;{me})");
        let create = |name: &str, sddl: &str, text: &str| {
            let path = dir.join(name).to_str().unwrap().to_owned();
            let mut sd = perfy_win::sddl::SecurityDescriptor::from_sddl(sddl).unwrap();
            perfy_win::fsobj::create_file(&path, &mut sd, text.as_bytes()).unwrap();
            path
        };
        let read = |path: &str, vendor| vendor_switch(path, &trusted, vendor);
        let missing = dir.join("absent.toml").to_str().unwrap().to_owned();
        assert_eq!(read(&missing, Vendor::PawnIo), Ok(VendorMode::Auto));
        const OFF: &str = "config_version = 1\n[vendors]\npawnio = \"off\"\n";
        let off = create("off.toml", &admin_only, OFF);
        assert_eq!(read(&off, Vendor::PawnIo), Ok(VendorMode::Off));
        assert_eq!(read(&off, Vendor::RyzenMasterSdk), Ok(VendorMode::Auto));
        let defaults = create("defaults.toml", &admin_only, "config_version = 1\n");
        assert_eq!(read(&defaults, Vendor::PawnIo), Ok(VendorMode::Auto));

        let e = vendor_switch(
            &off,
            &[
                perfy_win::secdesc::SYSTEM,
                perfy_win::secdesc::ADMINISTRATORS,
            ],
            Vendor::PawnIo,
        )
        .unwrap_err();
        assert!(e.starts_with(&off) && e.contains("not admin-only"), "{e}");
        let writable = create(
            "writable.toml",
            &format!("{admin_only}(A;;0x00000002;;;S-1-5-11)"),
            OFF,
        );
        let e = read(&writable, Vendor::PawnIo).unwrap_err();
        assert!(
            e.contains("not admin-only (S-1-5-11 has write rights"),
            "{e}"
        );
        let linked = dir.join("linked.toml");
        std::fs::hard_link(&off, &linked).unwrap();
        let e = read(linked.to_str().unwrap(), Vendor::PawnIo).unwrap_err();
        assert!(e.contains("2 links"), "{e}");
        let rejected = create(
            "rejected.toml",
            &admin_only,
            "config_version = 1\n[vendors]\npawnio = \"no\"\n",
        );
        let e = read(&rejected, Vendor::PawnIo).unwrap_err();
        assert!(
            e.starts_with(&rejected) && e.contains("line 3, column 1"),
            "{e}"
        );
    }

    #[test]
    fn the_disabled_text_is_bounded_ascii() {
        let effects = vec!["new service X\u{e9}".to_owned(); 100];
        let t = disabled_text(&effects);
        assert!(t.starts_with("UnexpectedSideEffect: 100 side effect(s): new service X?"));
        assert_eq!(t.chars().count(), MAX_DISABLED_TEXT);
        assert!(t.bytes().all(|b| (0x20..0x7f).contains(&b)));
    }

    /// The registry store writes and reads `RmsdkDisabled` (in a test key of the current user's hive), and
    /// fails when its key does not exist; the memory store keeps the reason.
    #[test]
    fn the_disabled_state_is_written_and_read_back() {
        let subkey = format!(
            r"Software\perfy-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let mut store = RegistryStore {
            hive: Hive::CurrentUser,
            subkey: subkey.clone(),
            value: RMSDK_DISABLED_VALUE,
        };
        assert_eq!(store.disabled(), Ok(None));
        assert!(store.disable("x").is_err(), "no key, nothing written");
        let me = perfy_win::token::process_user_sid().unwrap();
        perfy_win::regsetup::create_key(
            Hive::CurrentUser,
            &subkey,
            &format!("O:{me}D:P(A;CI;KA;;;{me})"),
        )
        .unwrap();
        assert_eq!(store.disabled(), Ok(None));
        store
            .disable("UnexpectedSideEffect: new service X")
            .unwrap();
        assert_eq!(
            store.disabled(),
            Ok(Some("UnexpectedSideEffect: new service X".to_owned()))
        );
        perfy_win::regsetup::delete_tree(Hive::CurrentUser, &subkey).unwrap();
        let mut memory = MemoryStore::default();
        assert_eq!(memory.disabled(), Ok(None));
        memory.disable("y").unwrap();
        assert_eq!(memory.disabled(), Ok(Some("y".to_owned())));
    }
}
