//! Typed service configuration read from `C:\ProgramData\Perfy\config.toml` (architecture.md §4).
//!
//! The file is parsed with the strict TOML subset of [`crate::toml_subset`], then checked against the schema below.
//! Unknown sections and keys, wrong types and values outside the allowed set are rejected with their line and
//! column. A missing file means [`Config::default`] (the caller decides; this module only parses). A rejected file
//! leaves the caller with its defaults or last-good configuration and the `ConfigError` service status.
//!
//! Schema (only what the design documents specify; open points are listed in docs/design/architecture.md §4):
//!
//! ```toml
//! config_version = 1      # required, must be 1
//!
//! [vendors]               # each "auto" (default) or "off"
//! rmsdk = "auto"
//! adlx = "auto"
//! presentmon = "auto"
//! pawnio = "auto"
//!
//! [log]
//! level = "info"          # "error", "warn", "info" (default) or "debug" (M3a.9)
//!
//! [analytics]             # the app -> workload map (M8.15, analytics.md §4); every key optional
//! game = ["MyGame.exe"]   # lists of image names: game, vr, build, ai, media, render, vm, other, never
//! never = ["Bank.exe"]
//! ```
//!
//! `[analytics]`: each key is a workload (or `never`, which excludes the app from every workload rule and from
//! frame timing) and lists image names, compared case-insensitively with `.exe` optional. A name is 1 to
//! [`MAX_APP_NAME_BYTES`] bytes, a file name only (no `\`, `/`, `:`, `*`, `?`, `"`, `<`, `>`, `|` or control
//! character, not `.` or `..`); at most [`MAX_APPS`] names in all; a name listed twice (in one list or two) is an
//! error. The order of the lists does not matter.
//!
//! The sections `[collect]`, `[storage]` and `[ipc]` are named by the design but have no specified keys yet:
//! they are accepted when empty, and any key in them is an unknown key.

#![deny(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::unwrap_used
)]

use std::fmt;

use crate::toml_subset::{self, Entry, ParseError, Pos, Scalar, Value};

/// The only configuration format version this build reads.
pub const CONFIG_VERSION: i64 = 1;

/// Sections named by the design that have no keys yet.
const RESERVED_SECTIONS: [&str; 3] = ["collect", "storage", "ipc"];
/// Image names in `[analytics]` at most, over every list.
pub const MAX_APPS: usize = 256;
/// Longest image name in `[analytics]`, in UTF-8 bytes (a Windows file name has at most 255 UTF-16 units).
pub const MAX_APP_NAME_BYTES: usize = 255;

/// Whether a vendor source may be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VendorMode {
    /// Used when present and verified.
    #[default]
    Auto,
    /// Never loaded or started; the source reports `Disabled` with `DisabledByConfig`.
    Off,
}

impl VendorMode {
    /// The value written in `config.toml`.
    pub const fn as_str(self) -> &'static str {
        match self {
            VendorMode::Auto => "auto",
            VendorMode::Off => "off",
        }
    }

    fn from_config(text: &str) -> Option<VendorMode> {
        match text {
            "auto" => Some(VendorMode::Auto),
            "off" => Some(VendorMode::Off),
            _ => None,
        }
    }
}

/// Vendor sources that `[vendors]` switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vendor {
    /// Ryzen Master Monitoring SDK (broker).
    RyzenMasterSdk,
    /// AMD ADLX and ADL (agent).
    Adlx,
    /// PresentMon child process (collector).
    PresentMon,
    /// PawnIO modules (broker).
    PawnIo,
}

impl Vendor {
    /// Every vendor, in the order the keys are written.
    pub const ALL: [Vendor; 4] = [
        Vendor::RyzenMasterSdk,
        Vendor::Adlx,
        Vendor::PresentMon,
        Vendor::PawnIo,
    ];

    /// The key in `[vendors]`.
    pub const fn key(self) -> &'static str {
        match self {
            Vendor::RyzenMasterSdk => "rmsdk",
            Vendor::Adlx => "adlx",
            Vendor::PresentMon => "presentmon",
            Vendor::PawnIo => "pawnio",
        }
    }

    fn from_key(key: &str) -> Option<Vendor> {
        Vendor::ALL.into_iter().find(|v| v.key() == key)
    }
}

/// The `[vendors]` section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VendorSettings {
    pub rmsdk: VendorMode,
    pub adlx: VendorMode,
    pub presentmon: VendorMode,
    pub pawnio: VendorMode,
}

impl VendorSettings {
    /// The mode of one vendor.
    pub fn mode(&self, vendor: Vendor) -> VendorMode {
        match vendor {
            Vendor::RyzenMasterSdk => self.rmsdk,
            Vendor::Adlx => self.adlx,
            Vendor::PresentMon => self.presentmon,
            Vendor::PawnIo => self.pawnio,
        }
    }

    fn slot(&mut self, vendor: Vendor) -> &mut VendorMode {
        match vendor {
            Vendor::RyzenMasterSdk => &mut self.rmsdk,
            Vendor::Adlx => &mut self.adlx,
            Vendor::PresentMon => &mut self.presentmon,
            Vendor::PawnIo => &mut self.pawnio,
        }
    }
}

/// Severity of a log record, most severe first; a logger at one level writes that level and the ones above it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum LogLevel {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
}

impl LogLevel {
    /// Every level, most severe first.
    pub const ALL: [LogLevel; 4] = [
        LogLevel::Error,
        LogLevel::Warn,
        LogLevel::Info,
        LogLevel::Debug,
    ];

    /// The value written in `config.toml` (and the level word of a log record, upper-cased).
    pub const fn as_str(self) -> &'static str {
        match self {
            LogLevel::Error => "error",
            LogLevel::Warn => "warn",
            LogLevel::Info => "info",
            LogLevel::Debug => "debug",
        }
    }

    fn from_config(text: &str) -> Option<LogLevel> {
        LogLevel::ALL.into_iter().find(|l| l.as_str() == text)
    }
}

/// What an app is mapped to in `[analytics]` (analytics.md §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppWorkload {
    Game,
    Vr,
    Build,
    Ai,
    Media,
    Vm,
    Other,
    /// Rendering and encoding (DEC-172).
    Render,
    /// Excluded: no workload rule counts the app, and it is never a frame-timing target.
    Never,
}

impl AppWorkload {
    /// Every key of `[analytics]`, in the order they are written.
    pub const ALL: [AppWorkload; 9] = [
        AppWorkload::Game,
        AppWorkload::Vr,
        AppWorkload::Build,
        AppWorkload::Ai,
        AppWorkload::Media,
        AppWorkload::Vm,
        AppWorkload::Other,
        AppWorkload::Render,
        AppWorkload::Never,
    ];

    /// The key in `[analytics]`.
    pub const fn key(self) -> &'static str {
        match self {
            AppWorkload::Game => "game",
            AppWorkload::Vr => "vr",
            AppWorkload::Build => "build",
            AppWorkload::Ai => "ai",
            AppWorkload::Media => "media",
            AppWorkload::Vm => "vm",
            AppWorkload::Other => "other",
            AppWorkload::Render => "render",
            AppWorkload::Never => "never",
        }
    }

    fn from_key(key: &str) -> Option<AppWorkload> {
        AppWorkload::ALL.into_iter().find(|w| w.key() == key)
    }
}

/// The `[analytics]` section: the user's app -> workload map, in file order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AnalyticsSettings {
    /// (image name as written, what it is mapped to).
    pub apps: Vec<(String, AppWorkload)>,
}

impl AnalyticsSettings {
    /// The names mapped to `w`, in file order.
    pub fn listed(&self, w: AppWorkload) -> impl Iterator<Item = &str> {
        self.apps
            .iter()
            .filter(move |(_, x)| *x == w)
            .map(|(name, _)| name.as_str())
    }
}

/// An image name in `[analytics]`: a bounded file name.
pub fn is_app_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_APP_NAME_BYTES
        && name != "."
        && name != ".."
        && !name.chars().any(|c| {
            c.is_control() || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
}

/// Simple case folding of an image name (SG4-F18): each character mapped through its one-to-one upper case,
/// then its one-to-one lower case (a character whose mapping is not one-to-one, such as `ß`, stays). Windows
/// compares file names case-insensitively beyond ASCII (`Ä.exe` is `ä.exe`), so the `[analytics]` map does too;
/// no accent or compatibility folding.
pub fn fold_name(name: &str) -> String {
    fn one(mut it: impl Iterator<Item = char>, c: char) -> char {
        match (it.next(), it.next()) {
            (Some(x), None) => x,
            _ => c,
        }
    }
    name.chars()
        .map(|c| {
            let upper = one(c.to_uppercase(), c);
            one(upper.to_lowercase(), upper)
        })
        .collect()
}

/// The comparison key of an image name: case-folded ([`fold_name`]), without a trailing `.exe`.
fn app_stem(name: &str) -> String {
    let folded = fold_name(name);
    match folded.strip_suffix(".exe") {
        Some(stem) if !stem.is_empty() => stem.to_owned(),
        _ => folded,
    }
}

/// The `[log]` section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LogSettings {
    /// Records below this level are not written.
    pub level: LogLevel,
}

/// The effective service configuration. `Config::default()` holds the compiled defaults.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Config {
    pub vendors: VendorSettings,
    pub log: LogSettings,
    pub analytics: AnalyticsSettings,
}

/// Why `config.toml` was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    /// Outside the TOML subset.
    Syntax(ParseError),
    /// The root has no `config_version`.
    MissingVersion,
    UnsupportedVersion {
        pos: Pos,
        found: i64,
    },
    UnknownSection {
        pos: Pos,
        name: String,
    },
    /// `section` is `None` for the root.
    UnknownKey {
        pos: Pos,
        section: Option<String>,
        key: String,
    },
    WrongType {
        pos: Pos,
        key: String,
        expected: &'static str,
        found: &'static str,
    },
    /// A value of the right type outside the allowed set; `allowed` lists it.
    InvalidValue {
        pos: Pos,
        key: String,
        allowed: &'static str,
    },
    /// An image name listed twice in `[analytics]` (compared case-insensitively, `.exe` optional).
    DuplicateApp {
        pos: Pos,
        name: String,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Keys and section names in errors come from the parser, so they are bare keys (letters, digits, '_', '-').
        match self {
            ConfigError::Syntax(e) => e.fmt(f),
            ConfigError::MissingVersion => {
                write!(
                    f,
                    "config_version is missing (expected config_version = {CONFIG_VERSION})"
                )
            }
            ConfigError::UnsupportedVersion { pos, found } => {
                write!(
                    f,
                    "{pos}: config_version {found} is not supported (expected {CONFIG_VERSION})"
                )
            }
            ConfigError::UnknownSection { pos, name } => {
                write!(f, "{pos}: unknown section [{name}]")
            }
            ConfigError::UnknownKey {
                pos,
                section: None,
                key,
            } => write!(f, "{pos}: unknown key `{key}`"),
            ConfigError::UnknownKey {
                pos,
                section: Some(s),
                key,
            } => {
                write!(f, "{pos}: unknown key `{key}` in [{s}]")
            }
            ConfigError::WrongType {
                pos,
                key,
                expected,
                found,
            } => {
                write!(f, "{pos}: `{key}` must be a {expected}, not a {found}")
            }
            ConfigError::InvalidValue { pos, key, allowed } => {
                write!(f, "{pos}: `{key}` must be {allowed}")
            }
            ConfigError::DuplicateApp { pos, name } => {
                write!(f, "{pos}: {name:?} is listed twice in [analytics]")
            }
        }
    }
}

impl std::error::Error for ConfigError {}

impl From<ParseError> for ConfigError {
    fn from(e: ParseError) -> Self {
        ConfigError::Syntax(e)
    }
}

impl Config {
    /// Parses and validates the content of `config.toml`.
    pub fn parse(bytes: &[u8]) -> Result<Config, ConfigError> {
        let doc = toml_subset::parse_bytes(bytes)?;
        let mut config = Config::default();
        let mut version = None;
        for entry in &doc.root {
            if entry.key != "config_version" {
                return Err(unknown_key(entry, None));
            }
            let found = integer(entry)?;
            if found != CONFIG_VERSION {
                return Err(ConfigError::UnsupportedVersion {
                    pos: entry.pos,
                    found,
                });
            }
            version = Some(found);
        }
        if version.is_none() {
            return Err(ConfigError::MissingVersion);
        }
        for table in &doc.tables {
            match table.name.as_str() {
                "vendors" => {
                    for entry in &table.entries {
                        let vendor = Vendor::from_key(&entry.key)
                            .ok_or_else(|| unknown_key(entry, Some("vendors")))?;
                        let text = string(entry)?;
                        let mode = VendorMode::from_config(text).ok_or_else(|| {
                            ConfigError::InvalidValue {
                                pos: entry.pos,
                                key: entry.key.clone(),
                                allowed: "\"auto\" or \"off\"",
                            }
                        })?;
                        *config.vendors.slot(vendor) = mode;
                    }
                }
                "log" => {
                    for entry in &table.entries {
                        if entry.key != "level" {
                            return Err(unknown_key(entry, Some("log")));
                        }
                        let text = string(entry)?;
                        config.log.level = LogLevel::from_config(text).ok_or_else(|| {
                            ConfigError::InvalidValue {
                                pos: entry.pos,
                                key: entry.key.clone(),
                                allowed: "\"error\", \"warn\", \"info\" or \"debug\"",
                            }
                        })?;
                    }
                }
                "analytics" => {
                    let mut seen: Vec<String> = Vec::new();
                    for entry in &table.entries {
                        let w = AppWorkload::from_key(&entry.key)
                            .ok_or_else(|| unknown_key(entry, Some("analytics")))?;
                        for name in strings(entry)? {
                            if !is_app_name(name) {
                                return Err(ConfigError::InvalidValue {
                                    pos: entry.pos,
                                    key: entry.key.clone(),
                                    allowed: "a list of image names (1 to 255 bytes, a file name without a path)",
                                });
                            }
                            let stem = app_stem(name);
                            if seen.contains(&stem) {
                                return Err(ConfigError::DuplicateApp {
                                    pos: entry.pos,
                                    name: name.to_owned(),
                                });
                            }
                            if seen.len() >= MAX_APPS {
                                return Err(ConfigError::InvalidValue {
                                    pos: entry.pos,
                                    key: entry.key.clone(),
                                    allowed: "at most 256 image names in [analytics]",
                                });
                            }
                            seen.push(stem);
                            config.analytics.apps.push((name.to_owned(), w));
                        }
                    }
                }
                name if RESERVED_SECTIONS.contains(&name) => {
                    if let Some(entry) = table.entries.first() {
                        return Err(unknown_key(entry, Some(name)));
                    }
                }
                name => {
                    return Err(ConfigError::UnknownSection {
                        pos: table.pos,
                        name: name.to_owned(),
                    });
                }
            }
        }
        Ok(config)
    }

    /// Writes the configuration as a complete `config.toml` that [`Config::parse`] reads back unchanged.
    pub fn to_toml(&self) -> String {
        let mut out = format!("config_version = {CONFIG_VERSION}\n\n[vendors]\n");
        for vendor in Vendor::ALL {
            out.push_str(vendor.key());
            out.push_str(" = \"");
            out.push_str(self.vendors.mode(vendor).as_str());
            out.push_str("\"\n");
        }
        out.push_str("\n[log]\nlevel = \"");
        out.push_str(self.log.level.as_str());
        out.push_str("\"\n");
        out.push_str(
            "\n# App -> workload map (analytics.md 4): image names, case-insensitive, \".exe\" optional.\n\
             # \"never\" excludes an app from every workload rule and from frame timing.\n[analytics]\n",
        );
        for w in AppWorkload::ALL {
            out.push_str(w.key());
            out.push_str(" = [");
            for (i, name) in self.analytics.listed(w).enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                // A name accepted by `parse` has no control character, so it always serialises.
                if toml_subset::write_string(&mut out, name).is_err() {
                    out.push_str("\"\"");
                }
            }
            out.push_str("]\n");
        }
        out
    }
}

fn unknown_key(entry: &Entry, section: Option<&str>) -> ConfigError {
    ConfigError::UnknownKey {
        pos: entry.pos,
        section: section.map(str::to_owned),
        key: entry.key.clone(),
    }
}

fn wrong_type(entry: &Entry, expected: &'static str) -> ConfigError {
    ConfigError::WrongType {
        pos: entry.pos,
        key: entry.key.clone(),
        expected,
        found: entry.value.type_name(),
    }
}

fn integer(entry: &Entry) -> Result<i64, ConfigError> {
    match &entry.value {
        Value::Scalar(Scalar::Integer(v)) => Ok(*v),
        _ => Err(wrong_type(entry, "integer")),
    }
}

fn string(entry: &Entry) -> Result<&str, ConfigError> {
    match &entry.value {
        Value::Scalar(Scalar::String(s)) => Ok(s),
        _ => Err(wrong_type(entry, "string")),
    }
}

/// An array of strings (an empty array included).
fn strings(entry: &Entry) -> Result<Vec<&str>, ConfigError> {
    match &entry.value {
        Value::Array(items) => items
            .iter()
            .map(|s| match s {
                Scalar::String(s) => Ok(s.as_str()),
                _ => Err(wrong_type(entry, "list of strings")),
            })
            .collect(),
        _ => Err(wrong_type(entry, "list of strings")),
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::unwrap_used
    )]

    use super::*;
    use crate::toml_subset::ParseErrorKind;
    use perfy_testkit::{Rng, check};

    fn pos(line: u32, column: u32) -> Pos {
        Pos { line, column }
    }

    fn parse(text: &str) -> Result<Config, ConfigError> {
        Config::parse(text.as_bytes())
    }

    #[test]
    fn version_alone_gives_the_defaults() {
        assert_eq!(parse("config_version = 1\n").unwrap(), Config::default());
    }

    #[test]
    fn defaults_use_every_vendor_source() {
        let defaults = Config::default();
        assert!(
            Vendor::ALL
                .iter()
                .all(|&v| defaults.vendors.mode(v) == VendorMode::Auto)
        );
    }

    #[test]
    fn vendor_switches_are_read() {
        let text =
            "config_version = 1\n[vendors]\nrmsdk = \"off\"\npawnio = \"off\"\nadlx = \"auto\"\n";
        let vendors = parse(text).unwrap().vendors;
        assert_eq!(
            vendors,
            VendorSettings {
                rmsdk: VendorMode::Off,
                adlx: VendorMode::Auto,
                presentmon: VendorMode::Auto,
                pawnio: VendorMode::Off,
            }
        );
    }

    #[test]
    fn log_levels_are_read() {
        for level in LogLevel::ALL {
            let text = format!(
                "config_version = 1\n[log]\nlevel = \"{}\"\n",
                level.as_str()
            );
            assert_eq!(parse(&text).unwrap().log.level, level);
        }
        assert_eq!(Config::default().log.level, LogLevel::Info);
        assert!(LogLevel::Error < LogLevel::Debug, "most severe first");
    }

    #[test]
    fn reserved_sections_are_accepted_when_empty() {
        let text = "config_version = 1\n[collect]\n[storage]\n[ipc]\n[log]\n[vendors]\n";
        assert_eq!(parse(text).unwrap(), Config::default());
    }

    #[test]
    fn version_is_required() {
        for text in ["", "# comment only\n", "[vendors]\nadlx = \"off\"\n"] {
            assert_eq!(parse(text), Err(ConfigError::MissingVersion), "{text:?}");
        }
    }

    #[test]
    fn other_versions_are_rejected() {
        assert_eq!(
            parse("\nconfig_version = 2"),
            Err(ConfigError::UnsupportedVersion {
                pos: pos(2, 1),
                found: 2
            })
        );
        assert_eq!(
            parse("config_version = \"1\""),
            Err(ConfigError::WrongType {
                pos: pos(1, 1),
                key: "config_version".into(),
                expected: "integer",
                found: "string",
            })
        );
        assert_eq!(
            parse("config_version = 1.0"),
            Err(ConfigError::WrongType {
                pos: pos(1, 1),
                key: "config_version".into(),
                expected: "integer",
                found: "float",
            })
        );
    }

    #[test]
    fn unknown_keys_and_sections_are_rejected() {
        assert_eq!(
            parse("config_version = 1\nretention_days = 30"),
            Err(ConfigError::UnknownKey {
                pos: pos(2, 1),
                section: None,
                key: "retention_days".into()
            })
        );
        assert_eq!(
            parse("config_version = 1\n[vendors]\nnvapi = \"off\""),
            Err(ConfigError::UnknownKey {
                pos: pos(3, 1),
                section: Some("vendors".into()),
                key: "nvapi".into()
            })
        );
        assert_eq!(
            parse("config_version = 1\n[storage]\n  data_dir = \"D:\\\\Perfy\""),
            Err(ConfigError::UnknownKey {
                pos: pos(3, 3),
                section: Some("storage".into()),
                key: "data_dir".into()
            })
        );
        assert_eq!(
            parse("config_version = 1\n[sampling]"),
            Err(ConfigError::UnknownSection {
                pos: pos(2, 1),
                name: "sampling".into()
            })
        );
    }

    #[test]
    fn vendor_values_are_auto_or_off_only() {
        for value in ["\"on\"", "\"Auto\"", "\"OFF\"", "\"\"", "\" auto\""] {
            let text = format!("config_version = 1\n[vendors]\nadlx = {value}");
            assert_eq!(
                parse(&text),
                Err(ConfigError::InvalidValue {
                    pos: pos(3, 1),
                    key: "adlx".into(),
                    allowed: "\"auto\" or \"off\""
                }),
                "{value}"
            );
        }
        for (value, found) in [
            ("true", "boolean"),
            ("0", "integer"),
            ("[\"auto\"]", "array"),
        ] {
            let text = format!("config_version = 1\n[vendors]\nadlx = {value}");
            assert_eq!(
                parse(&text),
                Err(ConfigError::WrongType {
                    pos: pos(3, 1),
                    key: "adlx".into(),
                    expected: "string",
                    found
                }),
                "{value}"
            );
        }
    }

    #[test]
    fn syntax_errors_keep_their_position() {
        let e = parse("config_version = 1\n[vendors]\nadlx.x = \"off\"").unwrap_err();
        assert!(matches!(
            e,
            ConfigError::Syntax(ParseError {
                pos: Pos { line: 3, column: 5 },
                kind: ParseErrorKind::Unsupported(_)
            })
        ));
        assert_eq!(
            e.to_string(),
            "line 3, column 5: dotted keys are not supported"
        );
    }

    #[test]
    fn errors_display_position_and_reason() {
        let cases = [
            (
                "config_version = 1\n[vendors]\nadlx = \"on\"",
                "line 3, column 1: `adlx` must be \"auto\" or \"off\"",
            ),
            (
                "config_version = 1\n[x]",
                "line 2, column 1: unknown section [x]",
            ),
            (
                "config_version = 1\n[collect]\nlevel = 1",
                "line 3, column 1: unknown key `level` in [collect]",
            ),
            (
                "config_version = 1\n[log]\nlevel = \"trace\"",
                "line 3, column 1: `level` must be \"error\", \"warn\", \"info\" or \"debug\"",
            ),
            (
                "config_version = 1\n[log]\nsize = 1",
                "line 3, column 1: unknown key `size` in [log]",
            ),
            (
                "config_version = 3",
                "line 1, column 1: config_version 3 is not supported (expected 1)",
            ),
            (
                "",
                "config_version is missing (expected config_version = 1)",
            ),
        ];
        for (text, message) in cases {
            assert_eq!(parse(text).unwrap_err().to_string(), message, "{text:?}");
        }
    }

    #[test]
    fn default_file_matches_the_golden() {
        let golden = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/golden/config-default.toml");
        perfy_testkit::golden::assert_text(&golden, &Config::default().to_toml());
    }

    fn gen_mode(rng: &mut Rng) -> VendorMode {
        if rng.chance(0.5) {
            VendorMode::Auto
        } else {
            VendorMode::Off
        }
    }

    fn gen_config(rng: &mut Rng) -> Config {
        Config {
            vendors: VendorSettings {
                rmsdk: gen_mode(rng),
                adlx: gen_mode(rng),
                presentmon: gen_mode(rng),
                pawnio: gen_mode(rng),
            },
            log: LogSettings {
                level: LogLevel::ALL[rng.below(LogLevel::ALL.len() as u64) as usize],
            },
            analytics: gen_analytics(rng),
        }
    }

    /// Unique names, grouped in the written order of the lists.
    fn gen_analytics(rng: &mut Rng) -> AnalyticsSettings {
        const NAMES: &[&str] = &[
            "Game.exe",
            "somegame",
            "OVRServer_x64.exe",
            "cl.exe",
            "ollama.exe",
            "vlc",
            "vmmem",
            "Editor.exe",
            "Bank App.exe",
            "a b c",
            "é.exe",
            "x-y_z.EXE",
        ];
        let mut names: Vec<&str> = NAMES.to_vec();
        let mut apps = Vec::new();
        for w in AppWorkload::ALL {
            for _ in 0..rng.below(3) {
                if names.is_empty() {
                    break;
                }
                let i = rng.below(names.len() as u64) as usize;
                apps.push((names.swap_remove(i).to_owned(), w));
            }
        }
        AnalyticsSettings { apps }
    }

    #[test]
    fn the_app_map_is_read_in_file_order() {
        let text = "config_version = 1\n[analytics]\nnever = [\"Bank.exe\"]\ngame = [\"MyGame.exe\", \"other game\"]\nbuild = []\n";
        let apps = parse(text).unwrap().analytics.apps;
        assert_eq!(
            apps,
            [
                ("Bank.exe".to_owned(), AppWorkload::Never),
                ("MyGame.exe".to_owned(), AppWorkload::Game),
                ("other game".to_owned(), AppWorkload::Game),
            ]
        );
        assert_eq!(
            parse("config_version = 1\n[analytics]\n").unwrap(),
            Config::default()
        );
    }

    #[test]
    fn app_names_are_bounded_file_names() {
        let long = "x".repeat(MAX_APP_NAME_BYTES + 1);
        for bad in [
            "",
            ".",
            "..",
            "C:\\\\Games\\\\a.exe",
            "dir/a.exe",
            "a:b",
            "a*.exe",
            "a?.exe",
            "a|b",
            "<a>",
            "a\\tb",
            long.as_str(),
        ] {
            let text = format!("config_version = 1\n[analytics]\ngame = [\"{bad}\"]\n");
            assert_eq!(
                parse(&text),
                Err(ConfigError::InvalidValue {
                    pos: pos(3, 1),
                    key: "game".into(),
                    allowed: "a list of image names (1 to 255 bytes, a file name without a path)",
                }),
                "{bad:?}"
            );
        }
        let ok = "x".repeat(MAX_APP_NAME_BYTES);
        let text = format!("config_version = 1\n[analytics]\ngame = [\"{ok}\"]\n");
        assert_eq!(parse(&text).unwrap().analytics.apps.len(), 1);
    }

    #[test]
    fn names_fold_case_beyond_ascii() {
        assert_eq!(fold_name("Äpfel.EXE"), "äpfel.exe");
        assert_eq!(fold_name("ΣΟΦΙΑΣ"), fold_name("σοφιας"));
        assert_eq!(
            fold_name("straße"),
            "straße",
            "no one-to-one upper case: kept"
        );
        assert_eq!(fold_name("\u{212A}"), "k", "Kelvin sign");
        assert_ne!(fold_name("Äpfel"), fold_name("Apfel"), "no accent folding");
    }

    #[test]
    fn an_app_listed_twice_is_rejected_case_insensitively() {
        for text in [
            "config_version = 1\n[analytics]\ngame = [\"A.exe\", \"a\"]\n",
            "config_version = 1\n[analytics]\ngame = [\"A.exe\"]\nnever = [\"A.EXE\"]\n",
            // SG4-F18: beyond ASCII too.
            "config_version = 1\n[analytics]\ngame = [\"Äpfel.exe\"]\nnever = [\"äPFEL\"]\n",
        ] {
            assert!(
                matches!(parse(text), Err(ConfigError::DuplicateApp { .. })),
                "{text:?}"
            );
        }
        assert_eq!(
            parse("config_version = 1\n[analytics]\ngame = [\"A\", \"a\"]")
                .unwrap_err()
                .to_string(),
            "line 3, column 1: \"a\" is listed twice in [analytics]"
        );
        assert!(
            parse("config_version = 1\n[analytics]\ngame = [\"a.exe.exe\", \"a.exe\"]\n").is_ok(),
            "only one .exe is optional"
        );
    }

    #[test]
    fn the_app_map_is_capped_and_typed() {
        let list = |n: usize| {
            (0..n)
                .map(|i| format!("\"app{i}.exe\""))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let text = format!(
            "config_version = 1\n[analytics]\ngame = [{}]\nother = [{}]\n",
            list(MAX_APPS),
            "\"extra.exe\""
        );
        assert_eq!(
            parse(&text),
            Err(ConfigError::InvalidValue {
                pos: pos(4, 1),
                key: "other".into(),
                allowed: "at most 256 image names in [analytics]",
            })
        );
        for (value, found) in [
            ("\"a.exe\"", "string"),
            ("[1]", "array"),
            ("true", "boolean"),
        ] {
            let text = format!("config_version = 1\n[analytics]\ngame = {value}\n");
            assert_eq!(
                parse(&text),
                Err(ConfigError::WrongType {
                    pos: pos(3, 1),
                    key: "game".into(),
                    expected: "list of strings",
                    found,
                }),
                "{value}"
            );
        }
        assert_eq!(
            parse("config_version = 1\n[analytics]\ngames = []\n"),
            Err(ConfigError::UnknownKey {
                pos: pos(3, 1),
                section: Some("analytics".into()),
                key: "games".into(),
            })
        );
    }

    #[test]
    fn written_configuration_reads_back_unchanged() {
        check("config-round-trip", 1_000, |rng, _| {
            let config = gen_config(rng);
            let text = config.to_toml();
            match Config::parse(text.as_bytes()) {
                Ok(back) if back == config => Ok(()),
                other => Err(format!("{text:?} read back as {other:?}")),
            }
        });
    }

    /// A valid file with one key added in a random section is rejected at that key's position.
    #[test]
    fn any_added_key_is_rejected_where_it_is() {
        const NAMES: &[&str] = &[
            "x",
            "level",
            "readers",
            "rmsdk_dir",
            "interval",
            "data_dir",
            "config_version",
        ];
        check("config-added-key", 5_000, |rng, _| {
            let mut lines: Vec<String> = gen_config(rng)
                .to_toml()
                .lines()
                .map(str::to_owned)
                .collect();
            // Insert after the version line (root) or after the [vendors] header and its entries (not in [log],
            // whose `level` key would be reported as the duplicate instead).
            let log = lines.iter().position(|l| l == "[log]").unwrap();
            let at = if rng.chance(0.5) {
                1
            } else {
                3 + rng.below(log as u64 - 3) as usize
            };
            let key = NAMES[rng.below(NAMES.len() as u64) as usize];
            lines.insert(at, format!("{key} = 1"));
            let text = lines.join("\n");
            let line = at as u32 + 1;
            let e = Config::parse(text.as_bytes())
                .err()
                .ok_or_else(|| format!("{text:?} accepted"))?;
            let ok = match &e {
                ConfigError::UnknownKey { pos, key: k, .. } => {
                    *pos == Pos { line, column: 1 } && k == key
                }
                ConfigError::Syntax(ParseError {
                    pos,
                    kind: ParseErrorKind::DuplicateKey(k),
                }) => *pos == Pos { line, column: 1 } && k == key,
                _ => false,
            };
            if ok {
                Ok(())
            } else {
                Err(format!("{text:?} gave {e:?}"))
            }
        });
    }

    const PIECES: &[&str] = &[
        "config_version",
        "=",
        " ",
        "1",
        "2",
        "\n",
        "[vendors]",
        "[storage]",
        "[x]",
        "rmsdk",
        "adlx",
        "presentmon",
        "pawnio",
        "\"auto\"",
        "\"off\"",
        "\"on\"",
        "#",
        "true",
        "[",
        "]",
        ".",
        "\"",
        "\r\n",
    ];

    fn config_campaign(name: &str, cases: u64) {
        check(name, cases, |rng, _| {
            let text: String = if rng.chance(0.5) {
                (0..rng.below(24))
                    .map(|_| PIECES[rng.below(PIECES.len() as u64) as usize])
                    .collect()
            } else {
                let mut t = gen_config(rng).to_toml().into_bytes();
                let at = rng.below(t.len() as u64) as usize;
                t[at] = PIECES[rng.below(PIECES.len() as u64) as usize].as_bytes()[0];
                String::from_utf8_lossy(&t).into_owned()
            };
            match Config::parse(text.as_bytes()) {
                Ok(config) => match Config::parse(config.to_toml().as_bytes()) {
                    Ok(back) if back == config => Ok(()),
                    other => Err(format!("{text:?} -> {config:?} -> {other:?}")),
                },
                Err(_) => Ok(()),
            }
        });
    }

    #[test]
    fn arbitrary_config_text_never_panics() {
        config_campaign("config-arbitrary", 100_000);
    }

    /// Slow tier: 10^6 cases, scaled by `PERFY_TEST_CASES_SCALE`.
    #[test]
    fn slow_arbitrary_config_text_campaign() {
        config_campaign("config-arbitrary-slow", 1_000_000);
    }
}
