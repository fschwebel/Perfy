//! Reader of this machine's profile (`msi-mpg-x870e-carbon-wifi-ryzen9-9950x3d.toml`, next to this file) for the
//! `hw` test tier (docs/dev/testing.md section 3, docs/hardware/capabilities.md section 7). Test code only, std
//! only: the hw tests of `perfy-collect` and `perfy-agent` include it with `#[path]` (one reader, no test crate in
//! between), and it is compiled into no shipped binary.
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
//! - in `[power]` (LAP-05, `perfy-collect` inventory battery hw test): `system_battery`, `lid` and `modern_standby`
//!   (booleans) and `chassis` (the `system.chassis` fact).
//!
//! The other keys are recorded facts that no test reads yet.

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

/// This machine's committed profile.
pub fn this_machine() -> Profile {
    parse(include_str!(
        "msi-mpg-x870e-carbon-wifi-ryzen9-9950x3d.toml"
    ))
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
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The committed profile parses, and its integrated GPU is the switched-off one of 2026-11-01.
    #[test]
    fn this_machines_profile_parses_and_its_integrated_gpu_is_switched_off() {
        let p = this_machine();
        assert_eq!(p.tables("gpu").count(), 2);
        assert_eq!(
            p.tables("board").next().and_then(|t| t.get("model")),
            Some("MPG X870E CARBON WIFI")
        );
        assert!(!p.integrated_gpu_on());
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
