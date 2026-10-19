//! Retail board facts (DEC-113, advisor.md §6.4): per board, the chipset and socket, the memory type, slot count
//! and maximum capacity, and the newest non-beta BIOS release its vendor listed, from the committed
//! `data/boards.tsv` (built by `cargo xtask facts` from the fetchers of `scripts/dev/facts`; official vendor
//! sources only). A board is identified by the inventory's `board.manufacturer` and `board.product` (SMBIOS type 2)
//! with the vendor conventions of the fetchers:
//!
//! | Vendor | `board.manufacturer` | `board.product` |
//! |---|---|---|
//! | ASUS | starts with `ASUSTeK` (or is `ASUS`) | the model name (`ROG CROSSHAIR X870E APEX`) |
//! | MSI | starts with `Micro-Star` (or is `MSI`) | `<model> (MS-xxxx)`; one MS code can carry several boards, one per BIOS line (`1.x`, `2.x`) |
//! | Gigabyte | starts with `Gigabyte` | the model name |
//! | ASRock | starts with `ASRock` | the model name |
//! | Colorful | starts with `COLORFUL` (unverified) | the model name with its revision (`CVN B760M FROZEN WIFI V20`; unverified) |
//! | EVGA | starts with `EVGA` (unverified) | the product EVGA's BIOS update checks (`Z690 DARK KINGPIN`) |
//! | Maxsun | starts with `MAXSUN` | `MS-<model>` (`MS-Challenger B650M`; read from 7 BIOS images, otherwise unverified; older boards use other codes) |
//! | NZXT | starts with `NZXT` (unverified) | the model name (`N7 B550`; unverified); BIOS versions show a `P` prefix (`P3.90`) |
//! | Supermicro | starts with `Supermicro` or `Super Micro` (unverified) | the board model (`X13SAE-F`; unverified) |
//!
//! Products are compared without case or white space. A product marked unverified in the facts file (a naming
//! convention or the model name that nobody has read in SMBIOS) is matched the same way, so only an inventory
//! product equal to the stored one finds it; its facts carry the caveat [`UNVERIFIED`], which lowers the
//! confidence. An absent manufacturer matches any vendor; a manufacturer that is none of these has no board
//! facts. On MSI boards the BIOS fact is found by MS code and the installed
//! BIOS line (the digit before the dot of `bios.version`, `1.A50`), so a release-note typo in the product
//! (`MEG X670 ACE` for the X670E board) or a board that shares its line with another still finds its BIOS family.
//!
//! The parser is strictly bounded ([`MAX_TEXT`], [`MAX_LINES`], [`MAX_FIELD`]) and never panics: a malformed file
//! is an error, and the built-in facts then have no board facts (a test checks that the committed file parses).

use super::date::Date;
use super::facts::{BiosRelease, BoardMemory, CURRENT_DAYS, Fact};

/// The committed retail board facts.
pub const BOARDS_TSV: &str = include_str!("../../data/boards.tsv");

/// Parser bounds: the text, its lines and each field.
pub const MAX_TEXT: usize = 1024 * 1024;
pub const MAX_LINES: usize = 20_000;
pub const MAX_FIELD: usize = 128;

/// The caveat of a fact whose board product was not read in SMBIOS (product_verified `no`).
pub const UNVERIFIED: &str = "board product name not verified in SMBIOS";

/// Days a capacity fact (slots, maximum memory) stays valid: a board's specification rarely changes, but a BIOS
/// update can raise the supported maximum.
pub const CAPACITY_DAYS: i64 = 730;

/// The board vendors of `boards.tsv`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Vendor {
    Asus,
    Msi,
    Gigabyte,
    Asrock,
    Colorful,
    Evga,
    Maxsun,
    Nzxt,
    Supermicro,
}

impl Vendor {
    pub const ALL: [Vendor; 9] = [
        Vendor::Asus,
        Vendor::Msi,
        Vendor::Gigabyte,
        Vendor::Asrock,
        Vendor::Colorful,
        Vendor::Evga,
        Vendor::Maxsun,
        Vendor::Nzxt,
        Vendor::Supermicro,
    ];

    /// The vendor's name as `boards.tsv` writes it.
    pub fn name(self) -> &'static str {
        match self {
            Vendor::Asus => "ASUS",
            Vendor::Msi => "MSI",
            Vendor::Gigabyte => "Gigabyte",
            Vendor::Asrock => "ASRock",
            Vendor::Colorful => "Colorful",
            Vendor::Evga => "EVGA",
            Vendor::Maxsun => "Maxsun",
            Vendor::Nzxt => "NZXT",
            Vendor::Supermicro => "Supermicro",
        }
    }

    fn from_name(name: &str) -> Option<Vendor> {
        Vendor::ALL.into_iter().find(|v| v.name() == name)
    }

    /// The vendor of an SMBIOS type 2 manufacturer (`ASUSTeK COMPUTER INC.`, `Micro-Star International Co.,
    /// Ltd.`, `Gigabyte Technology Co., Ltd.`, `ASRock`, `COLORFUL`, `EVGA`, `MAXSUN`, `NZXT`, `Supermicro`),
    /// case-insensitively.
    pub fn of_manufacturer(manufacturer: &str) -> Option<Vendor> {
        let m = manufacturer.trim().to_ascii_uppercase();
        let prefixes: [(&str, Vendor); 10] = [
            ("ASUSTEK", Vendor::Asus),
            ("MICRO-STAR", Vendor::Msi),
            ("GIGABYTE", Vendor::Gigabyte),
            ("ASROCK", Vendor::Asrock),
            ("COLORFUL", Vendor::Colorful),
            ("EVGA", Vendor::Evga),
            ("MAXSUN", Vendor::Maxsun),
            ("NZXT", Vendor::Nzxt),
            ("SUPERMICRO", Vendor::Supermicro),
            ("SUPER MICRO", Vendor::Supermicro),
        ];
        match m.as_str() {
            "ASUS" => Some(Vendor::Asus),
            "MSI" => Some(Vendor::Msi),
            _ => prefixes
                .into_iter()
                .find(|(p, _)| m.starts_with(p))
                .map(|(_, v)| v),
        }
    }

    /// Whether the installed SMBIOS BIOS version is the listed release `listed`: equal without case or surrounding
    /// spaces; on NZXT boards the firmware's `P` prefix (`P3.90`, listed as `3.90`) is ignored.
    pub fn is_listed_release(self, installed: &str, listed: &str) -> bool {
        let strip = |v: &str| -> String {
            let v = v.trim();
            let v = match (self, v.as_bytes()) {
                (Vendor::Nzxt, [b'P' | b'p', d, ..]) if d.is_ascii_digit() => {
                    v.get(1..).unwrap_or(v)
                }
                _ => v,
            };
            v.to_ascii_uppercase()
        };
        !installed.trim().is_empty() && strip(installed) == strip(listed)
    }
}

/// The match key of a product: upper case without white space (`cargo xtask facts` merges rows by the same key).
pub fn match_key(product: &str) -> String {
    product
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// The MS code of an MSI product, `7E49` in `MPG X870E CARBON WIFI (MS-7E49)`, upper case.
pub fn ms_code(product: &str) -> Option<String> {
    let key = match_key(product);
    let (_, rest) = key.split_once("(MS-")?;
    let code = rest.get(..4)?;
    (rest.get(4..5) == Some(")") && code.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then(|| code.to_owned())
}

/// The BIOS line of an MSI SMBIOS BIOS version: the digit before the dot (`1` in `1.A50`).
pub fn msi_line(version: &str) -> Option<u8> {
    let b = version.trim().as_bytes();
    match b {
        [d, b'.', rest @ ..] if d.is_ascii_digit() && !rest.is_empty() => Some(*d),
        _ => None,
    }
}

/// One board of `boards.tsv`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Board {
    pub vendor: Vendor,
    /// As the vendor reports it in SMBIOS type 2.
    pub product: String,
    pub chipset: String,
    pub socket: String,
    /// `DDR4` or `DDR5`.
    pub memory: Option<String>,
    pub slots: Option<u32>,
    /// GiB, as the vendor's specification states it ("256GB").
    pub max_gib: Option<u32>,
    /// The newest non-beta release on the as-of date: version and date.
    pub bios: Option<(String, Date)>,
    /// The product was read in SMBIOS (or follows the vendor's established convention); `false` for a naming
    /// convention or a model name nobody has read in SMBIOS (facts with the [`UNVERIFIED`] caveat).
    pub product_verified: bool,
}

/// The boards of a `boards.tsv` text with each vendor's as-of date and source.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Table {
    pub vendors: Vec<(Vendor, Date, String)>,
    pub boards: Vec<Board>,
}

fn field(f: &str) -> Result<&str, String> {
    if f.is_empty() || f.len() > MAX_FIELD || !f.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        return Err(format!(
            "a field is empty, longer than {MAX_FIELD} bytes or not printable ASCII"
        ));
    }
    Ok(f)
}

fn opt(f: &str) -> Option<&str> {
    (f != "-").then_some(f)
}

fn small_number(f: &str, max: u32) -> Result<Option<u32>, String> {
    match opt(f) {
        None => Ok(None),
        Some(s) if s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit()) => match s.parse() {
            Ok(n) if (1..=max).contains(&n) => Ok(Some(n)),
            _ => Err(format!("{s:?} is out of range")),
        },
        Some(s) => Err(format!("{s:?} is not a number")),
    }
}

/// Parses a `boards.tsv` text. Every line is bounded; any malformed line is an error (the committed file is
/// validated by `cargo xtask facts` and by a test).
pub fn parse(text: &str) -> Result<Table, String> {
    if text.len() > MAX_TEXT {
        return Err(format!("more than {MAX_TEXT} bytes"));
    }
    let mut table = Table::default();
    for (i, line) in text.lines().enumerate() {
        if i >= MAX_LINES {
            return Err(format!("more than {MAX_LINES} lines"));
        }
        let at = |e: String| format!("line {}: {e}", i.saturating_add(1));
        if let Some(rest) = line.strip_prefix("# as_of\t") {
            let mut f = rest.splitn(3, '\t');
            let (Some(v), Some(d), Some(source)) = (
                f.next().and_then(Vendor::from_name),
                f.next().and_then(Date::parse),
                f.next(),
            ) else {
                return Err(at("bad as_of line".to_owned()));
            };
            if table.vendors.iter().any(|(x, _, _)| *x == v) {
                return Err(at(format!("second as_of line for {}", v.name())));
            }
            if source.len() > 2 * MAX_FIELD || !source.bytes().all(|b| (0x20..0x7f).contains(&b)) {
                return Err(at("bad source text".to_owned()));
            }
            table.vendors.push((v, d, source.to_owned()));
            continue;
        }
        if line.starts_with('#') || line.is_empty() || line.starts_with("vendor\t") {
            continue;
        }
        let mut f = [""; 10];
        let mut n = 0;
        for part in line.split('\t') {
            let Some(slot) = f.get_mut(n) else {
                return Err(at("more than 10 fields".to_owned()));
            };
            *slot = field(part).map_err(at)?;
            n = n.saturating_add(1);
        }
        if n != f.len() {
            return Err(at(format!("{n} fields, not 10")));
        }
        let [
            vendor,
            product,
            chipset,
            socket,
            memory,
            slots,
            max,
            version,
            date,
            verified,
        ] = f;
        let vendor =
            Vendor::from_name(vendor).ok_or_else(|| at(format!("unknown vendor {vendor:?}")))?;
        if !table.vendors.iter().any(|(v, _, _)| *v == vendor) {
            return Err(at(format!("no as_of line for {}", vendor.name())));
        }
        let memory = match opt(memory) {
            None => None,
            Some(m @ ("DDR4" | "DDR5")) => Some(m.to_owned()),
            Some(m) => return Err(at(format!("memory type {m:?}"))),
        };
        let bios = match (opt(version), opt(date)) {
            (None, None) => None,
            (Some(v), Some(d)) => Some((
                v.to_owned(),
                Date::parse(d).ok_or_else(|| at(format!("BIOS date {d:?}")))?,
            )),
            _ => {
                return Err(at(
                    "a BIOS version without a date or a date without a version".to_owned(),
                ));
            }
        };
        let product_verified = match verified {
            "yes" => true,
            "no" => false,
            other => return Err(at(format!("product_verified {other:?}"))),
        };
        table.boards.push(Board {
            vendor,
            product: product.to_owned(),
            chipset: chipset.to_owned(),
            socket: socket.to_owned(),
            memory,
            slots: small_number(slots, 8).map_err(at)?,
            max_gib: small_number(max, 4096).map_err(at)?,
            bios,
            product_verified,
        });
    }
    Ok(table)
}

/// The BIOS facts (boards with a release; lower bounds that confirm "current" for [`CURRENT_DAYS`]) and the
/// capacity facts (boards with a slot count or a maximum; valid [`CAPACITY_DAYS`]) of a table, each with its
/// vendor's source and as-of date.
pub fn facts(table: &Table) -> (Vec<Fact<BiosRelease>>, Vec<Fact<BoardMemory>>) {
    let mut bios = Vec::new();
    let mut memory = Vec::new();
    for b in &table.boards {
        let Some((_, as_of, source)) = table.vendors.iter().find(|(v, _, _)| *v == b.vendor) else {
            continue;
        };
        let caveat = (!b.product_verified).then_some(UNVERIFIED);
        if let Some((version, date)) = &b.bios {
            bios.push(
                Fact::new(
                    BiosRelease {
                        vendor: b.vendor,
                        board: b.product.clone(),
                        version: version.clone(),
                        date: *date,
                    },
                    *as_of,
                    source,
                    caveat,
                )
                .valid_for(CURRENT_DAYS),
            );
        }
        if b.slots.is_some() || b.max_gib.is_some() {
            memory.push(
                Fact::new(
                    BoardMemory {
                        vendor: b.vendor,
                        board: b.product.clone(),
                        memory: b.memory.clone(),
                        slots: b.slots,
                        max_gib: b.max_gib,
                    },
                    *as_of,
                    source,
                    caveat,
                )
                .valid_for(CAPACITY_DAYS),
            );
        }
    }
    (bios, memory)
}

/// The inventory's board: `board.manufacturer`, `board.product` and `bios.version`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoardId<'a> {
    pub manufacturer: Option<&'a str>,
    pub product: &'a str,
    pub bios_version: Option<&'a str>,
}

impl BoardId<'_> {
    /// The vendors whose facts may describe this board: the manufacturer's, every vendor when it is absent, none
    /// when it is not a board vendor of the facts file.
    fn admits(&self, v: Vendor) -> bool {
        match self.manufacturer {
            None => true,
            Some(m) => Vendor::of_manufacturer(m) == Some(v),
        }
    }

    fn is_msi(&self) -> bool {
        match self.manufacturer {
            Some(m) => Vendor::of_manufacturer(m) == Some(Vendor::Msi),
            None => ms_code(self.product).is_some(),
        }
    }
}

/// How a board fact was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// The product, compared without case or white space.
    Product,
    /// MSI: the MS code and the installed BIOS line.
    MsCodeAndLine { line: u8 },
}

/// The one fact whose vendor admits the board and whose product has the board's match key.
fn by_product<'f, T>(
    facts: &'f [Fact<T>],
    id: &BoardId<'_>,
    vendor: impl Fn(&T) -> Vendor,
    product: impl Fn(&T) -> &str,
) -> Option<&'f Fact<T>> {
    let key = match_key(id.product);
    if key.is_empty() {
        return None;
    }
    let mut found = facts
        .iter()
        .filter(|f| id.admits(vendor(&f.value)) && match_key(product(&f.value)) == key);
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

/// The BIOS fact for the board. On an MSI board with a readable BIOS line, only the facts of its MS code and line
/// apply (they name one BIOS family; they must agree on the release); otherwise the product's.
pub fn find_bios<'f>(
    facts: &'f [Fact<BiosRelease>],
    id: &BoardId<'_>,
) -> Option<(&'f Fact<BiosRelease>, Via)> {
    let line = id.bios_version.and_then(msi_line);
    if let (true, Some(code), Some(line)) = (id.is_msi(), ms_code(id.product), line) {
        let same: Vec<&Fact<BiosRelease>> = facts
            .iter()
            .filter(|f| {
                f.value.vendor == Vendor::Msi
                    && ms_code(&f.value.board).as_deref() == Some(code.as_str())
                    && msi_line(&f.value.version) == Some(line)
            })
            .collect();
        let first = *same.first()?;
        if same
            .iter()
            .any(|f| f.value.version != first.value.version || f.value.date != first.value.date)
        {
            return None;
        }
        let key = match_key(id.product);
        return Some(
            match same.iter().find(|f| match_key(&f.value.board) == key) {
                Some(f) => (*f, Via::Product),
                None => (first, Via::MsCodeAndLine { line }),
            },
        );
    }
    by_product(facts, id, |b| b.vendor, |b| &b.board).map(|f| (f, Via::Product))
}

/// The capacity fact for the board, by product only.
pub fn find_memory<'f>(
    facts: &'f [Fact<BoardMemory>],
    id: &BoardId<'_>,
) -> Option<&'f Fact<BoardMemory>> {
    by_product(facts, id, |b| b.vendor, |b| &b.board)
}

#[cfg(test)]
#[path = "boards_tests.rs"]
mod tests;
