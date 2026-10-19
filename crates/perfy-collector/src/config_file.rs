//! The configuration file of the collector (architecture.md §4): loading at start and reload.
//!
//! - Location: the service reads `C:\ProgramData\Perfy\config.toml` (M3b); the console host reads
//!   `<data-dir>\config.toml` ([`FILE_NAME`] next to the database). A missing file is valid and means the
//!   compiled defaults.
//! - Parsing and validation: `perfy_model::config` (strict TOML subset, unknown keys rejected, errors with line and
//!   column). The file is read through a bounded reader: more than `toml_subset::MAX_INPUT_BYTES` is refused
//!   before parsing.
//! - At start a rejected file gives the compiled defaults and the `ConfigError` status; on a reload (the console
//!   host's `reload` command, the service's SERVICE_CONTROL_PARAMCHANGE) a rejected file keeps the last good
//!   configuration and sets `ConfigError`; a later good reload clears it. A reload that changes the effective
//!   configuration is forwarded to the runtime as `RuntimeEvent::ConfigChanged` by the caller.
//! - The service's file is read with [`Access::AdminOnly`] (M3b.5, threat model TM-42): it is opened without
//!   following reparse points, with one link and the expected final path (`perfy_win::fsobj::open_file`), its
//!   owner must be SYSTEM or Administrators and no other trustee may hold a write right
//!   (`perfy_win::secdesc::writable_only_by`); the bytes are then read through the same handle, so the checked
//!   file is the parsed one. A file that fails the check is rejected like a malformed one: compiled defaults and
//!   `ConfigError` at start, the last good configuration and `ConfigError` on a reload (PARAMCHANGE). The
//!   console host's file is read with [`Access::Plain`].

use perfy_model::config::Config;
use perfy_model::toml_subset::MAX_INPUT_BYTES;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Name of the configuration file in the console host's data directory.
pub const FILE_NAME: &str = "config.toml";

/// Where the effective configuration comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// No file: the compiled defaults.
    Defaults,
    /// The file, accepted.
    File,
    /// The file was rejected at start: the compiled defaults.
    DefaultsAfterError,
    /// The file was rejected by a reload: the last good configuration.
    LastGood,
}

/// The result of [`ConfigFile::reload`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reload {
    /// Accepted, and the effective configuration is the same.
    Unchanged,
    /// Accepted, and the effective configuration changed from `old` to the current one.
    Changed { old: Config },
    /// Rejected: the previous configuration stays; the text names the file, the line and the column.
    Rejected(String),
}

/// The effective configuration and the state of its file.
#[derive(Debug, Clone)]
pub struct ConfigFile {
    path: PathBuf,
    access: Access,
    current: Config,
    origin: Origin,
    error: Option<String>,
}

/// How the file is opened and checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access {
    /// The console host: a plain read.
    Plain,
    /// The service: owner and writers limited to these SIDs (SYSTEM and Administrators), no reparse point, one
    /// link; read through the checked handle.
    AdminOnly(Vec<String>),
}

impl Access {
    /// The service's access: SYSTEM and Administrators.
    pub fn service() -> Access {
        Access::AdminOnly(vec![
            perfy_ipc::sddl::SYSTEM.to_owned(),
            perfy_ipc::sddl::ADMINISTRATORS.to_owned(),
        ])
    }
}

/// Reads and parses `path` with `access`: `Ok(None)` when it does not exist.
pub fn read_with(path: &Path, access: &Access) -> Result<Option<Config>, String> {
    let Access::AdminOnly(trusted) = access else {
        return read(path);
    };
    let shown = path.display();
    let text = path
        .to_str()
        .ok_or_else(|| format!("{shown}: the path is not valid Unicode"))?;
    let Some(mut file) =
        perfy_win::fsobj::open_file(text).map_err(|e| format!("{shown}: refused: {e}"))?
    else {
        return Ok(None);
    };
    let got = file
        .descriptor()
        .map_err(|e| format!("{shown}: refused: {e}"))?;
    let trusted: Vec<&str> = trusted.iter().map(String::as_str).collect();
    perfy_win::secdesc::writable_only_by(&got.descriptor, &trusted, false)
        .map_err(|e| format!("{shown}: not admin-only ({e}); the file is ignored"))?;
    let bytes = file
        .read_limited(MAX_INPUT_BYTES)
        .map_err(|e| format!("{shown}: cannot be read: {e}"))?
        .ok_or_else(|| format!("{shown}: larger than {} KiB", MAX_INPUT_BYTES / 1024))?;
    Config::parse(&bytes)
        .map(Some)
        .map_err(|e| format!("{shown}: {e}"))
}

/// Reads and parses `path`: `Ok(None)` when it does not exist.
pub fn read(path: &Path) -> Result<Option<Config>, String> {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: cannot be read: {e}", path.display())),
    };
    let mut bytes = Vec::new();
    let limit = u64::try_from(MAX_INPUT_BYTES)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{}: cannot be read: {e}", path.display()))?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(format!(
            "{}: larger than {} KiB",
            path.display(),
            MAX_INPUT_BYTES / 1024
        ));
    }
    Config::parse(&bytes)
        .map(Some)
        .map_err(|e| format!("{}: {e}", path.display()))
}

impl ConfigFile {
    /// Loads the file at start: a rejected file gives the compiled defaults and [`ConfigFile::error`].
    #[cfg(test)]
    pub fn load(path: &Path) -> ConfigFile {
        ConfigFile::load_with(path, Access::Plain)
    }

    /// [`ConfigFile::load`] with `access` (the service's checks).
    pub fn load_with(path: &Path, access: Access) -> ConfigFile {
        let (current, origin, error) = match read_with(path, &access) {
            Ok(Some(c)) => (c, Origin::File, None),
            Ok(None) => (Config::default(), Origin::Defaults, None),
            Err(e) => (Config::default(), Origin::DefaultsAfterError, Some(e)),
        };
        ConfigFile {
            path: path.to_owned(),
            access,
            current,
            origin,
            error,
        }
    }

    /// Reads the file again. A rejected file keeps the current configuration and sets the error.
    pub fn reload(&mut self) -> Reload {
        match read_with(&self.path, &self.access) {
            Ok(found) => {
                let (new, origin) = match found {
                    Some(c) => (c, Origin::File),
                    None => (Config::default(), Origin::Defaults),
                };
                let old = std::mem::replace(&mut self.current, new);
                self.origin = origin;
                self.error = None;
                if old == self.current {
                    Reload::Unchanged
                } else {
                    Reload::Changed { old }
                }
            }
            Err(e) => {
                if self.origin == Origin::File || self.origin == Origin::Defaults {
                    self.origin = Origin::LastGood;
                }
                self.error = Some(e.clone());
                Reload::Rejected(e)
            }
        }
    }

    /// The effective configuration.
    pub fn current(&self) -> &Config {
        &self.current
    }

    /// Why the last load or reload was rejected (the `ConfigError` status), if it was.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// One line for the console: the file and what is in effect.
    pub fn describe(&self) -> String {
        let what = match self.origin {
            Origin::Defaults => "not present, compiled defaults",
            Origin::File => "loaded",
            Origin::DefaultsAfterError => "rejected, compiled defaults in use",
            Origin::LastGood => "rejected, the last good configuration stays",
        };
        let mut line = format!(
            "configuration {}: {what}; log level {}",
            self.path.display(),
            self.current.log.level.as_str()
        );
        if let Some(e) = &self.error {
            line.push_str(&format!(" ({e})"));
        }
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_model::config::LogLevel;
    use perfy_testkit::TestDir;

    fn write(path: &Path, text: &str) {
        std::fs::write(path, text).expect("write config");
    }

    #[test]
    fn a_missing_file_gives_the_defaults_without_error() {
        let dir = TestDir::new("config-missing");
        let c = ConfigFile::load(&dir.join(FILE_NAME));
        assert_eq!(c.current, Config::default());
        assert_eq!(c.origin, Origin::Defaults);
        assert_eq!(c.error(), None);
    }

    #[test]
    fn a_valid_file_is_loaded() {
        let dir = TestDir::new("config-valid");
        let path = dir.join(FILE_NAME);
        write(&path, "config_version = 1\n[log]\nlevel = \"debug\"\n");
        let c = ConfigFile::load(&path);
        assert_eq!(c.current.log.level, LogLevel::Debug);
        assert_eq!(c.origin, Origin::File);
    }

    #[test]
    fn a_rejected_file_at_start_gives_the_defaults_and_the_error_with_its_position() {
        let dir = TestDir::new("config-invalid");
        let path = dir.join(FILE_NAME);
        write(&path, "config_version = 1\n[log]\nlevel = \"loud\"\n");
        let c = ConfigFile::load(&path);
        assert_eq!(c.current, Config::default());
        assert_eq!(c.origin, Origin::DefaultsAfterError);
        let e = c.error().expect("error");
        assert!(e.ends_with(&format!(
            "{FILE_NAME}: line 3, column 1: `level` must be \"error\", \"warn\", \"info\" or \"debug\""
        )), "{e}");
    }

    #[test]
    fn a_rejected_reload_keeps_the_last_good_configuration() {
        let dir = TestDir::new("config-reload-rejected");
        let path = dir.join(FILE_NAME);
        write(&path, "config_version = 1\n[log]\nlevel = \"warn\"\n");
        let mut c = ConfigFile::load(&path);
        write(
            &path,
            "config_version = 1\n[log]\nlevel = \"warn\"\nextra = 1\n",
        );
        let Reload::Rejected(e) = c.reload() else {
            panic!("accepted");
        };
        assert!(
            e.contains("line 4, column 1: unknown key `extra` in [log]"),
            "{e}"
        );
        assert_eq!(c.current.log.level, LogLevel::Warn);
        assert_eq!(c.origin, Origin::LastGood);
        assert!(c.error().is_some());
        // A good reload clears the error.
        write(&path, "config_version = 1\n[log]\nlevel = \"warn\"\n");
        assert_eq!(c.reload(), Reload::Unchanged);
        assert_eq!((c.origin, c.error()), (Origin::File, None));
    }

    #[test]
    fn a_reload_reports_a_change_and_the_old_configuration() {
        let dir = TestDir::new("config-reload-changed");
        let path = dir.join(FILE_NAME);
        let mut c = ConfigFile::load(&path);
        write(&path, "config_version = 1\n[vendors]\nadlx = \"off\"\n");
        assert_eq!(
            c.reload(),
            Reload::Changed {
                old: Config::default()
            }
        );
        assert_eq!(c.current.vendors.adlx, perfy_model::config::VendorMode::Off);
        // Removing the file goes back to the defaults.
        std::fs::remove_file(&path).expect("remove");
        assert!(matches!(c.reload(), Reload::Changed { .. }));
        assert_eq!((c.current, c.origin), (Config::default(), Origin::Defaults));
    }

    #[test]
    fn oversized_and_unreadable_files_are_rejected() {
        let dir = TestDir::new("config-oversized");
        let path = dir.join(FILE_NAME);
        let mut text = String::from("config_version = 1\n");
        while text.len() <= MAX_INPUT_BYTES {
            text.push_str("# padding padding padding padding padding padding padding\n");
        }
        write(&path, &text);
        let c = ConfigFile::load(&path);
        assert!(c.error().expect("error").ends_with("larger than 64 KiB"));
        let folder = dir.join("as-folder");
        std::fs::create_dir(&folder).expect("folder");
        let c = ConfigFile::load(&folder);
        assert!(
            c.error().expect("error").contains("cannot be read"),
            "{:?}",
            c.error()
        );
        assert_eq!(c.current, Config::default());
    }

    /// The service's checked read (TM-42), on scratch files: the test user stands in for Administrators.
    mod admin_only {
        use super::*;
        use crate::programdata::{Trust, config_sddl};
        use perfy_win::sddl::SecurityDescriptor;

        fn access(trust: &Trust) -> Access {
            Access::AdminOnly(trust.admins.clone())
        }

        fn create(path: &Path, sddl: &str, text: &str) {
            let mut sd = SecurityDescriptor::from_sddl(sddl).expect("sddl");
            perfy_win::fsobj::create_file(path.to_str().expect("path"), &mut sd, text.as_bytes())
                .expect("create");
        }

        fn setup(label: &str) -> (TestDir, Trust, String) {
            let trust = Trust::for_tests().expect("not elevated");
            let owner = trust.owners[0].clone();
            (TestDir::new(label), trust, owner)
        }

        #[test]
        fn an_admin_only_file_is_read_through_the_checked_handle() {
            let (dir, trust, owner) = setup("config-admin-ok");
            let path = dir.join(FILE_NAME);
            create(
                &path,
                &config_sddl(&trust, &owner),
                "config_version = 1\n[log]\nlevel = \"warn\"\n",
            );
            let c = ConfigFile::load_with(&path, access(&trust));
            assert_eq!((c.origin, c.error()), (Origin::File, None));
            assert_eq!(c.current.log.level, LogLevel::Warn);
            let missing = ConfigFile::load_with(&dir.join("absent.toml"), access(&trust));
            assert_eq!((missing.origin, missing.error()), (Origin::Defaults, None));
        }

        /// A file another trustee may write, or owned by someone else, is ignored: defaults and ConfigError.
        #[test]
        fn a_file_others_may_write_or_own_is_ignored() {
            let (dir, trust, owner) = setup("config-admin-writable");
            let path = dir.join(FILE_NAME);
            let writable = format!("{}(A;;0x00000002;;;S-1-5-11)", config_sddl(&trust, &owner));
            create(
                &path,
                &writable,
                "config_version = 1\n[log]\nlevel = \"debug\"\n",
            );
            let c = ConfigFile::load_with(&path, access(&trust));
            assert_eq!(c.origin, Origin::DefaultsAfterError);
            assert_eq!(c.current, Config::default());
            let e = c.error().expect("error");
            assert!(
                e.contains("not admin-only (S-1-5-11 has write rights"),
                "{e}"
            );

            let other = dir.join("other.toml");
            create(&other, &config_sddl(&trust, &owner), "config_version = 1\n");
            let c = ConfigFile::load_with(&other, Access::service());
            let e = c
                .error()
                .expect("the production trust refuses the test user's file");
            assert!(e.contains("is not an administrator"), "{e}");
        }

        /// A hard link or a junction under the name is refused before anything is read.
        #[test]
        fn links_under_the_name_are_refused() {
            let (dir, trust, owner) = setup("config-admin-links");
            let real = dir.join("real.toml");
            create(&real, &config_sddl(&trust, &owner), "config_version = 1\n");
            let linked = dir.join(FILE_NAME);
            std::fs::hard_link(&real, &linked).expect("hard link");
            let c = ConfigFile::load_with(&linked, access(&trust));
            assert!(
                c.error().expect("error").contains("2 links"),
                "{:?}",
                c.error()
            );

            let folder = dir.join("folder");
            std::fs::create_dir(&folder).expect("folder");
            let junction = dir.join("junction.toml");
            let system = std::env::var_os("SystemRoot").expect("SystemRoot");
            let cmd = Path::new(&system).join("System32").join("cmd.exe");
            let status = std::process::Command::new(cmd)
                .args(["/d", "/c", "mklink", "/J"])
                .arg(&junction)
                .arg(&folder)
                .stdout(std::process::Stdio::null())
                .status()
                .expect("mklink");
            assert!(status.success());
            let c = ConfigFile::load_with(&junction, access(&trust));
            assert!(
                c.error().expect("error").contains("reparse point"),
                "{:?}",
                c.error()
            );
        }

        /// A reload (PARAMCHANGE) of a file that became writable by others keeps the last good configuration.
        #[test]
        fn a_reload_of_a_tampered_file_keeps_the_last_good_configuration() {
            let (dir, trust, owner) = setup("config-admin-reload");
            let path = dir.join(FILE_NAME);
            create(
                &path,
                &config_sddl(&trust, &owner),
                "config_version = 1\n[log]\nlevel = \"warn\"\n",
            );
            let mut c = ConfigFile::load_with(&path, access(&trust));
            std::fs::remove_file(&path).expect("remove");
            let writable = format!("{}(A;;0x00000002;;;S-1-5-11)", config_sddl(&trust, &owner));
            create(
                &path,
                &writable,
                "config_version = 1\n[log]\nlevel = \"debug\"\n",
            );
            assert!(matches!(c.reload(), Reload::Rejected(e) if e.contains("not admin-only")));
            assert_eq!(c.current.log.level, LogLevel::Warn);
            assert_eq!(c.origin, Origin::LastGood);
        }
    }
}
