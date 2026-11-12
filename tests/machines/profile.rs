//! Reader of the machine profile for the `hw` test tier (docs/dev/testing.md section 3, docs/hardware/capabilities.md
//! section 7). Test code only, std only: the hw tests of `perfy-collect`, `perfy-agent`, `perfy-gpu-amd` and
//! `perfy-win` include it with `#[path]` (one reader, no test crate in between; each uses part of it), and it is
//! compiled into no shipped binary.
//!
//! The profile of the PC that runs the hw tests is not committed: [`this_machine`] reads it at run time from
//! `%LOCALAPPDATA%\Perfy-dev\machine.toml` ([`PATH_VARIABLE`] overrides the path) and fails the test with a message
//! naming that path when it cannot be read. `example-desktop.toml`, next to this file, documents the format with the
//! fixtures' reference desktop; tests outside the hw tier parse only that example ([`example`]).
//!
//! It reads the subset of TOML the profile uses: full-line `#` comments, blank lines, `[table]` and `[[array]]`
//! headers, and `key = value` lines (a quoted string, a number, `true`, `false` or a one-line array, kept as text).
//! Any other line fails the test that reads the profile, so a profile edit the reader does not understand is never
//! skipped silently.
//!
//! Keys tests read:
//! - in each `[[gpu]]` table ([`Profile::integrated_gpu_on`]): `kind` (`discrete` or `integrated`) and `enabled`:
//!   `true` (the default when the key is absent) while the GPU is on; `false` while it is switched off, that is while
//!   Windows, D3DKMT and ADLX do not list it. The tests then check that it is not listed, and check its values only
//!   while it is on;
//! - in the discrete `[[gpu]]` table ([`Profile::discrete_gpu_number`], `perfy-agent` and `perfy-gpu-amd` ADLX hw
//!   tests): `board_power_w_max`, the range maximum of the board-power sensor, and `board_power_w_default`, the
//!   default board power (the power cap at 0 % of the tuning slider), in watts;
//! - in `[power]` (LAP-05, `perfy-collect` inventory battery hw test): `system_battery`, `lid` and `modern_standby`
//!   (booleans) and `chassis` (the `system.chassis` fact);
//! - in each `[[disk]]` table (`perfy-win` storage hw test): `bus`, the internal drives' storage buses in order.
//!
//! The other keys are recorded facts that no test reads yet.

#![allow(dead_code)]

/// One table of the profile: its header (`gpu` for each `[[gpu]]`, `cpu.energy_meters` for
/// `[cpu.energy_meters]`, empty for the keys before the first header) and its `key = value` lines in file order,
/// strings without their quotes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub name: String,
    pub entries: Vec<(String, String)>,
}

impl Table {
    /// The value of `key`, if the table has it.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// A boolean key: `default` when absent; any value other than `true` or `false` fails the test.
    pub fn flag(&self, key: &str, default: bool) -> bool {
        match self.get(key) {
            None => default,
            Some("true") => true,
            Some("false") => false,
            Some(other) => panic!(
                "machine profile: [{}] {key} = {other} is neither true nor false",
                self.name
            ),
        }
    }
}

/// A parsed profile: its tables in file order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub tables: Vec<Table>,
}

/// The environment variable that overrides the profile's path.
pub const PATH_VARIABLE: &str = "PERFY_MACHINE_PROFILE";

/// The committed example profile (the format's documentation), from the repository root.
pub const EXAMPLE: &str = "tests/machines/example-desktop.toml";

/// Where [`this_machine`] reads the profile: [`PATH_VARIABLE`] when it is set and not empty, otherwise
/// `%LOCALAPPDATA%\Perfy-dev\machine.toml`. Fails the test when neither variable is set.
pub fn path() -> std::path::PathBuf {
    if let Some(path) = std::env::var_os(PATH_VARIABLE).filter(|p| !p.is_empty()) {
        return path.into();
    }
    let local = std::env::var_os("LOCALAPPDATA")
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| {
            panic!(
                r"machine profile: neither {PATH_VARIABLE} nor LOCALAPPDATA is set; the hw tests read this machine's profile from %LOCALAPPDATA%\Perfy-dev\machine.toml (format: {EXAMPLE})"
            )
        });
    std::path::Path::new(&local)
        .join("Perfy-dev")
        .join("machine.toml")
}

/// This machine's profile, read at run time from [`path`]; a file that cannot be read fails the test with a message
/// naming the path and the example.
pub fn this_machine() -> Profile {
    read(&path())
}

/// The profile at `path`; a file that cannot be read fails the test with a message naming `path`, the default
/// location and the example.
pub fn read(path: &std::path::Path) -> Profile {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| {
        panic!(
            r"machine profile {} cannot be read ({e}): the hw tests read this machine's profile from %LOCALAPPDATA%\Perfy-dev\machine.toml ({PATH_VARIABLE} overrides the path); copy {EXAMPLE} there and write this machine's values",
            path.display()
        )
    });
    parse(&text)
}

/// The committed example profile (`example-desktop.toml`), for tests outside the hw tier.
pub fn example() -> Profile {
    parse(include_str!("example-desktop.toml"))
}

/// Parses `text` (the subset described in the module documentation); a line outside it panics with its number.
pub fn parse(text: &str) -> Profile {
    let mut tables = vec![Table {
        name: String::new(),
        entries: Vec::new(),
    }];
    for (number, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let header = line
            .strip_prefix("[[")
            .and_then(|l| l.strip_suffix("]]"))
            .or_else(|| line.strip_prefix('[').and_then(|l| l.strip_suffix(']')));
        if let Some(name) = header {
            let name = name.trim();
            assert!(
                !name.is_empty()
                    && name.bytes().all(|b| b.is_ascii_lowercase()
                        || b.is_ascii_digit()
                        || b"._".contains(&b)),
                "machine profile line {}: table header {line:?}",
                number + 1
            );
            tables.push(Table {
                name: name.to_owned(),
                entries: Vec::new(),
            });
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            panic!(
                "machine profile line {}: not a key = value line: {line:?}",
                number + 1
            );
        };
        let (key, value) = (key.trim(), value.trim());
        assert!(
            !key.is_empty()
                && key
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
            "machine profile line {}: key {key:?}",
            number + 1
        );
        let value = match value.strip_prefix('"') {
            Some(rest) => rest
                .strip_suffix('"')
                .filter(|s| !s.contains('"'))
                .unwrap_or_else(|| panic!("machine profile line {}: string {value:?}", number + 1)),
            None => {
                assert!(
                    !value.is_empty() && !value.contains('#'),
                    "machine profile line {}: value {value:?}",
                    number + 1
                );
                value
            }
        };
        if let Some(table) = tables.last_mut() {
            table.entries.push((key.to_owned(), value.to_owned()));
        }
    }
    Profile { tables }
}

impl Profile {
    /// The tables named `name` (each `[[gpu]]` of the profile for `gpu`), in file order.
    pub fn tables<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Table> + 'a {
        self.tables.iter().filter(move |t| t.name == name)
    }

    /// Whether the profile's integrated GPU is on: its `[[gpu]]` table (`kind = "integrated"`) has no `enabled`
    /// key or `enabled = true`. Fails the test when the profile has no integrated GPU, or several.
    pub fn integrated_gpu_on(&self) -> bool {
        let integrated: Vec<&Table> = self
            .tables("gpu")
            .filter(|t| t.get("kind") == Some("integrated"))
            .collect();
        assert_eq!(
            integrated.len(),
            1,
            "machine profile: one [[gpu]] with kind = \"integrated\" expected"
        );
        integrated.first().is_some_and(|t| t.flag("enabled", true))
    }

    /// The number `key` of the profile's discrete GPU (its `[[gpu]]` table with `kind = "discrete"`). Fails the test
    /// when the profile has no discrete GPU or several, or when the key is absent or not a finite number.
    pub fn discrete_gpu_number(&self, key: &str) -> f64 {
        let discrete: Vec<&Table> = self
            .tables("gpu")
            .filter(|t| t.get("kind") == Some("discrete"))
            .collect();
        assert_eq!(
            discrete.len(),
            1,
            "machine profile: one [[gpu]] with kind = \"discrete\" expected"
        );
        discrete
            .first()
            .and_then(|t| t.get(key))
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or_else(|| {
                panic!("machine profile: the discrete [[gpu]] needs {key} = <number>")
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example profile parses: two GPUs, the reference desktop's board, and its integrated GPU switched on.
    #[test]
    fn the_example_profile_parses_and_its_integrated_gpu_is_on() {
        let p = example();
        assert_eq!(p.tables("gpu").count(), 2);
        assert_eq!(
            p.tables("board").next().and_then(|t| t.get("model")),
            Some("MPG X870E CARBON WIFI")
        );
        assert!(p.integrated_gpu_on());
        assert_eq!(p.discrete_gpu_number("board_power_w_max"), 242.0);
        assert_eq!(p.discrete_gpu_number("board_power_w_default"), 220.0);
    }

    /// A discrete GPU number fails when the key is absent or not a number, and when there is no discrete GPU.
    #[test]
    fn discrete_gpu_numbers_fail_unless_present_and_finite() {
        let p = parse("[[gpu]]\nkind = \"discrete\"\nwatts = 220.0\nname = \"x\"\nbad = inf\n");
        assert_eq!(p.discrete_gpu_number("watts"), 220.0);
        for key in ["absent", "name", "bad"] {
            let result = std::panic::catch_unwind(|| p.discrete_gpu_number(key));
            assert!(result.is_err(), "{key}");
        }
        let none = parse("[[gpu]]\nkind = \"integrated\"\nwatts = 1\n");
        assert!(std::panic::catch_unwind(|| none.discrete_gpu_number("watts")).is_err());
    }

    /// A profile that cannot be read fails with a message naming its path, the default location and the example.
    #[test]
    fn a_missing_profile_fails_naming_its_path_and_the_example() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let missing = std::env::temp_dir().join(format!(
            "perfy-test-missing-profile-{}-{nanos}.toml",
            std::process::id()
        ));
        let panic =
            std::panic::catch_unwind(|| read(&missing)).expect_err("a missing profile fails");
        let message = panic.downcast_ref::<String>().cloned().unwrap_or_default();
        for part in [
            missing.display().to_string(),
            r"%LOCALAPPDATA%\Perfy-dev\machine.toml".to_owned(),
            EXAMPLE.to_owned(),
        ] {
            assert!(message.contains(&part), "{part:?} in {message:?}");
        }
    }

    /// `enabled` defaults to true, reads `true` and `false`, and fails on anything else; lines outside the subset
    /// fail with their number.
    #[test]
    fn enabled_defaults_to_on_and_other_lines_fail() {
        let on = parse("[[gpu]]\nkind = \"integrated\"\n");
        assert!(on.integrated_gpu_on());
        let off = parse("# switched off\n[[gpu]]\nkind = \"integrated\"\nenabled = false\n");
        assert!(!off.integrated_gpu_on());
        for bad in [
            "[[gpu]]\nkind = \"integrated\"\nenabled = no\n",
            "[[gpu]]\nkind = \"integrated\"\nenabled = false # trailing\n",
            "[[gpu]]\nkind = \"integrated\"\nlooks like nothing\n",
            "[[gpu]]\nkind = \"integ\"rated\"\n",
            "[[GPU]]\nkind = \"integrated\"\n",
            "[[gpu]]\nkind = \"discrete\"\n",
        ] {
            let result = std::panic::catch_unwind(|| parse(bad).integrated_gpu_on());
            assert!(result.is_err(), "{bad:?}");
        }
    }
}
