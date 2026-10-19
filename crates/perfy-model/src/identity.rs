//! Entity and series identity.
//!
//! Identities must stay stable across reboots, driver resets and device renumbering, so they never use
//! per-boot handles (GPU LUIDs, PDH disk numbers, interface indexes):
//! `cpu/pkg0[/ccdN[/coreN[/lpN]]]`, `gpu/<PnP instance id>`, `disk/<model>/<serial>`,
//! `net/<interface GUID>`, `chip/<name>`, `mem`, `sys`. Free-text parts are normalized and
//! percent-escaped so that a key is always one unambiguous, printable ASCII string.

use crate::units::{Resolution, Unit};
use std::fmt;

/// Kinds of entity, the first segment of an [`EntityKey`].
const KINDS: [&str; 7] = ["cpu", "gpu", "disk", "net", "chip", "mem", "sys"];

const MAX_KEY_LEN: usize = 512;

/// Characters kept verbatim in a free-text part; everything else is `%XX`-escaped (UTF-8 bytes).
fn verbatim(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':' | b'&' | b'{' | b'}' | b'\\')
}

/// Escapes a free-text part (after collapsing whitespace runs and trimming).
pub fn escape_part(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::with_capacity(collapsed.len());
    for &b in collapsed.as_bytes() {
        if verbatim(b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Reverses [`escape_part`]; `None` if the part is malformed.
pub fn unescape_part(part: &str) -> Option<String> {
    let bytes = part.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            let hex = part.get(i + 1..i + 3)?;
            if !hex
                .bytes()
                .all(|h| h.is_ascii_digit() || (b'A'..=b'F').contains(&h))
            {
                return None;
            }
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else if verbatim(b) {
            out.push(b);
            i += 1;
        } else {
            return None;
        }
    }
    String::from_utf8(out).ok()
}

/// A stable identifier of a measured thing.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntityKey(String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidKey(pub &'static str);

impl fmt::Display for InvalidKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for InvalidKey {}

impl EntityKey {
    /// Rejects free text that cannot name a device: control characters, or only dots.
    fn check_text(text: &str) -> Result<(), InvalidKey> {
        if text.chars().any(char::is_control) {
            return Err(InvalidKey("control character in key text"));
        }
        if !text.trim().is_empty() && text.trim().chars().all(|c| c == '.') {
            return Err(InvalidKey("key text made of dots only"));
        }
        Ok(())
    }

    fn from_parts(kind: &str, parts: &[String]) -> Result<EntityKey, InvalidKey> {
        let mut key = kind.to_owned();
        for p in parts {
            if p.is_empty() {
                return Err(InvalidKey("empty key part"));
            }
            key.push('/');
            key.push_str(p);
        }
        if key.len() > MAX_KEY_LEN {
            return Err(InvalidKey("key too long"));
        }
        Ok(EntityKey(key))
    }

    pub fn system() -> EntityKey {
        EntityKey("sys".to_owned())
    }

    pub fn memory() -> EntityKey {
        EntityKey("mem".to_owned())
    }

    pub fn cpu_package(package: u16) -> EntityKey {
        EntityKey(format!("cpu/pkg{package}"))
    }

    pub fn cpu_ccd(package: u16, ccd: u16) -> EntityKey {
        EntityKey(format!("cpu/pkg{package}/ccd{ccd}"))
    }

    pub fn cpu_core(package: u16, ccd: u16, core: u16) -> EntityKey {
        EntityKey(format!("cpu/pkg{package}/ccd{ccd}/core{core}"))
    }

    pub fn cpu_logical(package: u16, ccd: u16, core: u16, lp: u16) -> EntityKey {
        EntityKey(format!("cpu/pkg{package}/ccd{ccd}/core{core}/lp{lp}"))
    }

    /// A GPU by its PnP instance id (case-insensitive, so normalized to upper case).
    pub fn gpu(pnp_instance_id: &str) -> Result<EntityKey, InvalidKey> {
        Self::check_text(pnp_instance_id)?;
        Self::from_parts("gpu", &[escape_part(&pnp_instance_id.to_ascii_uppercase())])
    }

    /// A disk by model and serial number (whitespace collapsed; case preserved).
    pub fn disk(model: &str, serial: &str) -> Result<EntityKey, InvalidKey> {
        Self::check_text(model)?;
        Self::check_text(serial)?;
        Self::from_parts("disk", &[escape_part(model), escape_part(serial)])
    }

    /// A network interface by its interface GUID (normalized to lower case, with braces).
    pub fn net(interface_guid: &str) -> Result<EntityKey, InvalidKey> {
        let g = interface_guid
            .trim()
            .trim_matches(|c| c == '{' || c == '}')
            .to_ascii_lowercase();
        let valid = g.len() == 36
            && g.char_indices().all(|(i, c)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    c == '-'
                } else {
                    c.is_ascii_hexdigit()
                }
            });
        if !valid {
            return Err(InvalidKey("not an interface GUID"));
        }
        Self::from_parts("net", &[format!("{{{g}}}")])
    }

    /// A monitoring chip or device by name (e.g. `nct6687d-r`, `kraken`).
    pub fn chip(name: &str) -> Result<EntityKey, InvalidKey> {
        Self::check_text(name)?;
        Self::from_parts("chip", &[escape_part(&name.to_ascii_lowercase())])
    }

    /// Parses a key and accepts it only in the canonical form the constructors above produce, so that
    /// one entity always has exactly one key (no alternative escaping, case, numbering or GUID form).
    pub fn parse(text: &str) -> Result<EntityKey, InvalidKey> {
        if text.is_empty() || text.len() > MAX_KEY_LEN {
            return Err(InvalidKey("bad key length"));
        }
        let mut parts = text.split('/');
        let kind = parts.next().unwrap_or_default();
        if !KINDS.contains(&kind) {
            return Err(InvalidKey("unknown entity kind"));
        }
        let parts: Vec<&str> = parts.collect();
        let free = |p: &str| unescape_part(p).ok_or(InvalidKey("malformed key part"));
        let num = |p: &str, prefix: &str| -> Result<u16, InvalidKey> {
            p.strip_prefix(prefix)
                .and_then(|n| n.parse().ok())
                .ok_or(InvalidKey("malformed CPU key part"))
        };
        let rebuilt = match (kind, parts.as_slice()) {
            ("sys", []) => EntityKey::system(),
            ("mem", []) => EntityKey::memory(),
            ("cpu", [pkg]) => EntityKey::cpu_package(num(pkg, "pkg")?),
            ("cpu", [pkg, ccd]) => EntityKey::cpu_ccd(num(pkg, "pkg")?, num(ccd, "ccd")?),
            ("cpu", [pkg, ccd, core]) => {
                EntityKey::cpu_core(num(pkg, "pkg")?, num(ccd, "ccd")?, num(core, "core")?)
            }
            ("cpu", [pkg, ccd, core, lp]) => EntityKey::cpu_logical(
                num(pkg, "pkg")?,
                num(ccd, "ccd")?,
                num(core, "core")?,
                num(lp, "lp")?,
            ),
            ("gpu", [id]) => EntityKey::gpu(&free(id)?)?,
            ("disk", [model, serial]) => EntityKey::disk(&free(model)?, &free(serial)?)?,
            ("net", [guid]) => EntityKey::net(&free(guid)?)?,
            ("chip", [name]) => EntityKey::chip(&free(name)?)?,
            _ => return Err(InvalidKey("wrong number of key parts")),
        };
        if rebuilt.0 == text {
            Ok(rebuilt)
        } else {
            Err(InvalidKey("key is not in canonical form"))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn kind(&self) -> &str {
        self.0.split('/').next().unwrap_or_default()
    }
}

impl fmt::Display for EntityKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A metric name: lower-case dotted words, append-only once published (e.g. `cpu.busy`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MetricName(String);

impl MetricName {
    pub fn new(name: &str) -> Result<MetricName, InvalidKey> {
        let ok = !name.is_empty()
            && name.len() <= 96
            && name.split('.').all(|w| {
                !w.is_empty()
                    && w.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            });
        if ok {
            Ok(MetricName(name.to_owned()))
        } else {
            Err(InvalidKey("metric names are lower-case dotted words"))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Where a value came from (e.g. `pdh`, `emi`, `adlx`, `rmsdk`, `pawnio`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceName(String);

impl SourceName {
    pub fn new(name: &str) -> Result<SourceName, InvalidKey> {
        let ok = (1..=32).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if ok {
            Ok(SourceName(name.to_owned()))
        } else {
            Err(InvalidKey("source names are short lower-case words"))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Identity of a series: what is measured, on which entity, by which source.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SeriesKey {
    pub metric: MetricName,
    pub entity: EntityKey,
    pub source: SourceName,
}

/// How successive values relate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SeriesKind {
    /// An instantaneous level (temperature, utilization).
    Gauge = 1,
    /// An amount per tick derived from a cumulative counter (bytes, energy).
    Delta = 2,
    /// An enumerated state (parked, limiter label).
    State = 3,
}

/// Static description of a series. Changing the unit or the resolution creates a new series.
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesDesc {
    pub key: SeriesKey,
    pub unit: Unit,
    pub kind: SeriesKind,
    pub resolution: Resolution,
    /// Width of the underlying hardware or OS counter, for wrap handling of delta series.
    pub counter_bits: Option<u8>,
}

/// Catalogue id of a series, assigned by the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SeriesId(pub u32);

#[cfg(test)]
mod tests {
    use super::*;
    use perfy_testkit::check;

    #[test]
    fn constructors_produce_the_documented_grammar() {
        assert_eq!(
            EntityKey::cpu_logical(0, 1, 9, 19).as_str(),
            "cpu/pkg0/ccd1/core9/lp19"
        );
        let gpu =
            EntityKey::gpu(r"PCI\VEN_1002&DEV_7550&subsys_05721043&REV_C0\6&2f4a91c&0&00000001")
                .expect("valid");
        assert_eq!(
            gpu.as_str(),
            r"gpu/PCI\VEN_1002&DEV_7550&SUBSYS_05721043&REV_C0\6&2F4A91C&0&00000001"
        );
        let disk = EntityKey::disk("WD_BLACK SN850X 4000GB", " S6XYZ/12 ").expect("valid");
        assert_eq!(disk.as_str(), "disk/WD_BLACK%20SN850X%204000GB/S6XYZ%2F12");
        let net = EntityKey::net("{0F1E2D3C-4B5A-6978-8796-A5B4C3D2E1F0}").expect("valid");
        assert_eq!(net.as_str(), "net/{0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0}");
    }

    #[test]
    fn pnp_ids_differing_only_in_case_are_the_same_gpu() {
        let a = EntityKey::gpu(r"pci\ven_1002&dev_7550").expect("valid");
        let b = EntityKey::gpu(r"PCI\VEN_1002&DEV_7550").expect("valid");
        assert_eq!(a, b);
    }

    #[test]
    fn parse_accepts_constructed_keys_and_rejects_malformed_ones() {
        for key in [
            EntityKey::system(),
            EntityKey::memory(),
            EntityKey::cpu_ccd(0, 0),
            EntityKey::disk("model", "serial").expect("valid"),
            EntityKey::chip("NCT6687D-R").expect("valid"),
        ] {
            assert_eq!(EntityKey::parse(key.as_str()), Ok(key.clone()));
        }
        for bad in ["", "cpu//x", "printer/x", "disk/a b", "disk/%G1", "gpu/%4"] {
            assert!(EntityKey::parse(bad).is_err(), "{bad:?}");
        }
        assert!(EntityKey::net("not-a-guid").is_err());
    }

    /// Regression (SG0 review R-18): one entity must have exactly one key.
    #[test]
    fn parse_rejects_every_non_canonical_or_ungrammatical_key() {
        let canonical = [
            EntityKey::cpu_logical(0, 1, 7, 15),
            EntityKey::gpu("PCI\\VEN_1002&DEV_7550\\4&1").expect("valid"),
            EntityKey::disk("WD_BLACK SN850X 4000GB", "S0000").expect("valid"),
            EntityKey::net("{0A1B2C3D-0000-1111-2222-333344445555}").expect("valid"),
        ];
        for key in &canonical {
            assert_eq!(EntityKey::parse(key.as_str()).as_ref(), Ok(key));
        }
        for bad in [
            "disk/%41/x",
            "disk/A",
            "disk/a/b/c",
            "net/not-a-guid",
            "net/{0A1B2C3D-0000-1111-2222-333344445555}",
            "cpu/anything",
            "cpu/pkg01",
            "cpu/pkg0/core1",
            "cpu/pkg70000",
            "sys/x/y",
            "mem/x",
            "disk/../x",
            "disk/%00/x",
            "gpu/pci%5Cven",
            "chip/NCT6687D",
            "chip/a%20%20b",
        ] {
            assert!(EntityKey::parse(bad).is_err(), "{bad:?}");
        }
        assert!(EntityKey::disk("model\u{7}", "s").is_err());
        assert!(EntityKey::chip("..").is_err());
    }

    #[test]
    fn escaping_round_trips_arbitrary_text() {
        check("entity-part-escaping", 20_000, |rng, _| {
            let len = rng.below(24) as usize;
            let text: String = (0..len)
                .map(|_| {
                    let c = rng.below(0x3000) as u32;
                    char::from_u32(c).unwrap_or('?')
                })
                .collect();
            let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let escaped = escape_part(&text);
            if !escaped.is_ascii() || escaped.contains('/') {
                return Err(format!("not printable ASCII without '/': {escaped:?}"));
            }
            match unescape_part(&escaped) {
                Some(back) if back == collapsed => Ok(()),
                other => Err(format!("{text:?} -> {escaped:?} -> {other:?}")),
            }
        });
    }

    #[test]
    fn metric_and_source_names_are_validated() {
        assert!(MetricName::new("cpu.busy").is_ok());
        assert!(MetricName::new("gpu.engine.video_codec").is_ok());
        for bad in ["", "Cpu.busy", "cpu..busy", "cpu.busy.", "cpu busy"] {
            assert!(MetricName::new(bad).is_err(), "{bad:?}");
        }
        assert!(SourceName::new("pdh").is_ok());
        assert!(SourceName::new("PDH").is_err());
    }
}
