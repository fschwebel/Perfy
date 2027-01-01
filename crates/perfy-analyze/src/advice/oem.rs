//! OEM system BIOS facts (DEC-113, advisor.md §6.4): the newest BIOS release that Dell, HP and Lenovo list for
//! a system in their official update catalogs, from the committed `data/oem.tsv` (built by `cargo xtask facts`
//! from the fetchers of `scripts/dev/facts`). A prebuilt PC carries the OEM's own board, whose SMBIOS type 2
//! product is not a retail board name, so these facts are matched by system manufacturer plus the key each
//! vendor's catalog uses:
//!
//! | Vendor | `system.manufacturer` | Key |
//! |---|---|---|
//! | Dell | starts with `Dell` | `system.sku`: the catalog's system ID (4 hexadecimal digits) |
//! | HP | `HP`, or starts with `HP ` or `Hewlett-Packard` | `board.product`: the platform ID (4 hexadecimal digits) |
//! | Lenovo | `LENOVO` | the first 4 characters of `system.product`: the machine type |
//!
//! Keys are compared case-insensitively. Like the board BIOS facts, an OEM BIOS fact is a lower bound: "a
//! release at least this new existed on the as-of date" (DEC-113).

use super::date::Date;
use super::facts::Fact;
use perfy_model::inventory::OemVendor;

/// The OEM vendors of `oem.tsv`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Vendor {
    Dell,
    Hp,
    Lenovo,
}

impl Vendor {
    pub const ALL: [Vendor; 3] = [Vendor::Dell, Vendor::Hp, Vendor::Lenovo];

    /// The vendor's name as `oem.tsv` writes it.
    pub fn name(self) -> &'static str {
        match self {
            Vendor::Dell => "Dell",
            Vendor::Hp => "HP",
            Vendor::Lenovo => "Lenovo",
        }
    }

    fn from_name(name: &str) -> Option<Vendor> {
        Vendor::ALL.into_iter().find(|v| v.name() == name)
    }

    /// The vendor of an SMBIOS system manufacturer, if Perfy has OEM facts for it: the same test as the
    /// collector's for the `oemtool.*` keys ([`OemVendor::of_manufacturer`]).
    pub fn of_manufacturer(manufacturer: &str) -> Option<Vendor> {
        OemVendor::of_manufacturer(manufacturer).map(|v| match v {
            OemVendor::Dell => Vendor::Dell,
            OemVendor::Hp => Vendor::Hp,
            OemVendor::Lenovo => Vendor::Lenovo,
        })
    }

    /// The inventory key the system key is read from.
    pub fn key_source(self) -> &'static str {
        match self {
            Vendor::Dell => "system.sku",
            Vendor::Hp => "board.product",
            Vendor::Lenovo => "system.product",
        }
    }

    /// The vendor's update tool, named in the advice. Dell (382/T1-18): Dell Command | Update is for its business models;
    /// its consumer models ship SupportAssist (the names of the OEM update tool item, D10).
    pub fn update_tool(self) -> &'static str {
        match self {
            Vendor::Dell => {
                "Dell SupportAssist (consumer models) or Dell Command | Update (business models)"
            }
            Vendor::Hp => "HP Support Assistant or HP Image Assistant",
            Vendor::Lenovo => "Lenovo Vantage or Lenovo System Update",
        }
    }

    /// The catalog key of a system from the value of [`Vendor::key_source`]: upper case; for Lenovo the first
    /// 4 characters. `None` when the value does not have the key's form.
    pub fn key_of(self, value: &str) -> Option<String> {
        let v = value.trim().to_ascii_uppercase();
        let k = match self {
            Vendor::Dell | Vendor::Hp => v.as_str(),
            Vendor::Lenovo => v.get(..4)?,
        };
        self.valid_key(k).then(|| k.to_owned())
    }

    /// Whether `key` has the form of this vendor's catalog key: 4 upper-case hexadecimal digits (Dell, HP) or
    /// 4 upper-case letters or digits (Lenovo).
    pub fn valid_key(self, key: &str) -> bool {
        let hex = matches!(self, Vendor::Dell | Vendor::Hp);
        key.len() == 4
            && key.bytes().all(|b| {
                b.is_ascii_digit()
                    || if hex {
                        (b'A'..=b'F').contains(&b)
                    } else {
                        b.is_ascii_uppercase()
                    }
            })
    }
}

/// The newest BIOS release a vendor's catalog lists for a system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OemBios {
    /// As the catalog writes it: `01.25.00` (HP), `1.48_1.28` or `M2WKT65A_1.101` (Lenovo), `1.20.0` (Dell).
    pub version: String,
    pub date: Date,
}

/// One system of `oem.tsv`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OemSystem {
    pub vendor: Vendor,
    /// Upper case; see [`Vendor::valid_key`].
    pub key: String,
    /// The vendor's model names for the key.
    pub model: String,
    /// `None` when the catalog gives no single BIOS release for the key (a Lenovo machine type listed under
    /// two models with different BIOS images, a BIOS dated after the as-of date): no BIOS claim is made.
    pub bios: Option<OemBios>,
    /// The catalog's domain, `-` without a BIOS release.
    pub domain: String,
}

impl OemSystem {
    /// The version token that the installed SMBIOS BIOS version shows for the listed release: the part before
    /// the first `_`, without a leading `BIOS` (Lenovo writes `1.48_1.28` for BIOS 1.48 with EC 1.28,
    /// `BIOS1.64_EC1.35`, and `M2WKT65A_1.101` for the ThinkCentre BIOS ID M2WKT65A).
    pub fn version_token(&self) -> Option<&str> {
        let v = self.bios.as_ref()?.version.as_str();
        let first = v.split('_').next().unwrap_or(v);
        let t = first.strip_prefix("BIOS").unwrap_or(first).trim();
        (!t.is_empty()).then_some(t)
    }

    /// Whether the installed SMBIOS BIOS version is the listed release: it holds the version token as a whole
    /// word (HP reports `T95 Ver. 01.25.00`, a ThinkPad `N3BET48W (1.48 )`). A catalog date can be the package
    /// date, days after the ROM date the BIOS reports, so the listed release itself is never called older.
    pub fn is_installed(&self, installed: &str) -> bool {
        let Some(token) = self.version_token() else {
            return false;
        };
        let hay = installed.to_ascii_uppercase();
        let needle = token.to_ascii_uppercase();
        let boundary = |c: Option<char>| c.is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '.'));
        hay.match_indices(&needle).any(|(i, m)| {
            boundary(hay.get(..i).and_then(|s| s.chars().next_back()))
                && boundary(
                    hay.get(i.saturating_add(m.len())..)
                        .and_then(|s| s.chars().next()),
                )
        })
    }
}

/// How the inventory's system relates to the OEM facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OemMatch<'a> {
    /// The system manufacturer is not Dell, HP or Lenovo (or is absent): the board facts apply.
    NotOem,
    /// An OEM system whose key is absent or not in the facts file.
    Unknown {
        vendor: Vendor,
    },
    Found(&'a Fact<OemSystem>),
}

/// The system of the inventory among `systems`: the vendor from `system.manufacturer`, then its key.
pub fn find<'a>(
    systems: &'a [Fact<OemSystem>],
    get: impl Fn(&str) -> Option<&'a str>,
) -> OemMatch<'a> {
    let Some(vendor) = get("system.manufacturer").and_then(Vendor::of_manufacturer) else {
        return OemMatch::NotOem;
    };
    let key = get(vendor.key_source()).and_then(|v| vendor.key_of(v));
    match key.and_then(|k| {
        systems
            .iter()
            .find(|f| f.value.vendor == vendor && f.value.key == k)
    }) {
        Some(f) => OemMatch::Found(f),
        None => OemMatch::Unknown { vendor },
    }
}

/// The systems of an `oem.tsv` text as facts with their vendor's as-of date and, for a catalog that states its own date
/// (`# read_on`), the day it was read. A malformed line is an error: the committed file is validated by
/// `cargo xtask facts` and by a test.
pub fn parse(text: &str) -> Result<Vec<Fact<OemSystem>>, String> {
    let mut as_of: Vec<(Vendor, Date)> = Vec::new();
    let mut read_on: Vec<(Vendor, Date)> = Vec::new();
    let mut out = Vec::new();
    let vendor_date = |rest: &str| {
        let mut f = rest.split('\t');
        Some((
            f.next().and_then(Vendor::from_name)?,
            f.next().and_then(Date::parse)?,
        ))
    };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("# as_of\t") {
            as_of.push(vendor_date(rest).ok_or_else(|| format!("bad as_of line {line:?}"))?);
            continue;
        }
        if let Some(rest) = line.strip_prefix("# read_on\t") {
            read_on.push(vendor_date(rest).ok_or_else(|| format!("bad read_on line {line:?}"))?);
            continue;
        }
        if line.starts_with('#') || line.is_empty() || line.starts_with("vendor\t") {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        let [vendor, key, model, version, date, domain] = f.as_slice() else {
            return Err(format!("not 6 fields: {line:?}"));
        };
        let vendor =
            Vendor::from_name(vendor).ok_or_else(|| format!("unknown vendor: {line:?}"))?;
        if !vendor.valid_key(key) {
            return Err(format!("bad key: {line:?}"));
        }
        let (_, vendor_as_of) = as_of
            .iter()
            .find(|(v, _)| *v == vendor)
            .ok_or_else(|| format!("no as_of line for {}", vendor.name()))?;
        let bios = if *version == "-" {
            None
        } else {
            let date = Date::parse(date).ok_or_else(|| format!("bad BIOS date: {line:?}"))?;
            Some(OemBios {
                version: (*version).to_owned(),
                date,
            })
        };
        let source = format!("{} update catalog ({domain})", vendor.name());
        let fact = Fact::new(
            OemSystem {
                vendor,
                key: (*key).to_owned(),
                model: (*model).to_owned(),
                bios,
                domain: (*domain).to_owned(),
            },
            *vendor_as_of,
            &source,
            None,
        );
        out.push(match read_on.iter().find(|(v, _)| *v == vendor) {
            Some((_, day)) => fact.read_on(*day),
            None => fact,
        });
    }
    Ok(out)
}

/// The committed OEM facts.
pub const OEM_TSV: &str = include_str!("../../data/oem.tsv");

#[cfg(test)]
#[path = "oem_tests.rs"]
mod tests;
