//! `cargo xtask facts`, retail board part: builds the committed retail board facts,
//! `crates/perfy-analyze/data/boards.tsv` (DEC-113), from the TSVs that the board fetchers of `scripts/dev/facts`
//! write (one per vendor under `target/facts/`, [`Vendor::dir`], with `as_of.txt` beside it): the ASUS, MSI,
//! Colorful, EVGA, Maxsun, NZXT and Supermicro fetchers' and the assisted Gigabyte session's (which writes `-` for
//! a fact it did not find, read as empty).
//!
//! The input's structure is checked strictly: the header ([`INPUT_HEADER`], or [`INPUT_HEADER_VERIFIED`] with the
//! `smbios_verified` column `yes`/`no`), 11 or 12 fields per row, the vendor, at most [`MAX_ROWS`] rows and
//! [`MAX_INPUT`] bytes; a violation fails the build. A row's SMBIOS product is verified when the input gives one
//! and, with the 12th column, marks it `yes` (read from the vendor's firmware or update tool); a row without one
//! is stored under its model name, unverified. Perfy matches both the same way (the product, without case or
//! spaces) and names an unverified product as a caveat. The content is normalised and filtered, every drop being
//! reported: a row whose SMBIOS product is not plain ASCII within [`MAX_PRODUCT`] characters, whose chipset is not
//! in [`CHIPSETS`], whose socket is not the chipset's, or whose source is not `https` on the vendor's domains is
//! dropped; an implausible field (memory type, slots, capacity) is emptied; a BIOS release with an invalid version
//! or date, or dated after the as-of date, is dropped from its row. Rows with the same vendor and product (compared
//! without case or spaces, as Perfy matches them) are merged: fields that differ are emptied (a BIOS release that
//! differs is dropped), and a product listed under two chipsets is dropped. A memory type, slot count or maximum that
//! no input row states keeps the committed value of the same board ([`keep_memory`]). Only facts are written (no model text
//! beyond the product, no URL); the sources are named per vendor in the header. The file is at most
//! [`crate::facts::MAX_BYTES`]. A vendor whose input is absent or has no usable row keeps its committed block, and
//! what an input loses against the committed file is reported ([`crate::facts::losses`]).

use crate::facts::{Listed, as_of_file, has_rows, iso_days, iso_text, losses};
use crate::perfycsv::days_from_civil;
use std::collections::BTreeMap;
use std::path::Path;

pub const INPUT_HEADER: &str = "vendor\tmodel\tsmbios_product\tchipset\tsocket\tmemory_type\tdimm_slots\t\
                                max_memory_gib\tbios_version\tbios_date\tsource_url";
/// The input header of the fetchers that state whether the SMBIOS product was verified (12th column).
pub const INPUT_HEADER_VERIFIED: &str = "vendor\tmodel\tsmbios_product\tchipset\tsocket\tmemory_type\t\
                                         dimm_slots\tmax_memory_gib\tbios_version\tbios_date\tsource_url\t\
                                         smbios_verified";
pub const OUTPUT_COLUMNS: &str = "vendor\tproduct\tchipset\tsocket\tmemory\tslots\tmax_gib\tbios_version\t\
                                  bios_date\tproduct_verified";
const AS_OF: &str = "# as_of\t";
/// Input limits: a vendor TSV larger than this is refused unread.
pub const MAX_INPUT: u64 = 4 * 1024 * 1024;
pub const MAX_ROWS: usize = 4000;
/// SMBIOS strings are short; a longer product is not a board name.
pub const MAX_PRODUCT: usize = 64;
const MAX_VERSION: usize = 16;

/// A board vendor: its name in the files, its input folder, the sources its rows come from and the domains a row's
/// source URL may name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Vendor {
    pub name: &'static str,
    /// The input folder under `target/facts/`, which holds `<file>` and `as_of.txt`.
    pub dir: &'static str,
    /// The input TSV's file name.
    pub file: &'static str,
    pub source: &'static str,
    pub domains: &'static [&'static str],
}

pub const VENDORS: [Vendor; 9] = [
    Vendor {
        name: "ASUS",
        dir: "boards/asus",
        file: "asus.tsv",
        source: "official ASUS support pages on www.asus.com and rog.asus.com",
        domains: &["www.asus.com", "rog.asus.com"],
    },
    Vendor {
        name: "MSI",
        dir: "boards/msi",
        file: "msi.tsv",
        source: "official MSI BIOS release notes and user guides on download-2.msi.com",
        domains: &["download-2.msi.com"],
    },
    Vendor {
        name: "Gigabyte",
        dir: "gigabyte",
        file: "gigabyte.tsv",
        source: "official Gigabyte support pages on www.gigabyte.com",
        domains: &["www.gigabyte.com", "download.gigabyte.com"],
    },
    Vendor {
        name: "ASRock",
        dir: "boards/asrock",
        file: "asrock.tsv",
        source: "official ASRock support pages on www.asrock.com",
        domains: &["www.asrock.com", "download.asrock.com"],
    },
    Vendor {
        name: "Colorful",
        dir: "boards/colorful",
        file: "colorful.tsv",
        source: "official Colorful product pages on www.colorfulgroup.com and www.colorful.cn",
        domains: &["www.colorfulgroup.com", "www.colorful.cn"],
    },
    Vendor {
        name: "EVGA",
        dir: "boards/evga",
        file: "evga.tsv",
        source: "official EVGA manuals and BIOS packages on www.evga.com",
        domains: &["www.evga.com"],
    },
    Vendor {
        name: "Maxsun",
        dir: "boards/maxsun",
        file: "maxsun.tsv",
        source: "official Maxsun pages on www.maxsun.com.cn and www.maxsun.com",
        domains: &["www.maxsun.com.cn", "www.maxsun.com"],
    },
    Vendor {
        name: "NZXT",
        dir: "boards/nzxt",
        file: "nzxt.tsv",
        source: "official NZXT support articles on support.nzxt.com",
        domains: &["support.nzxt.com", "nzxt.com"],
    },
    Vendor {
        name: "Supermicro",
        dir: "boards/supermicro",
        file: "supermicro.tsv",
        source: "official Supermicro product and BIOS pages on www.supermicro.com",
        domains: &["www.supermicro.com"],
    },
];

/// The chipsets in scope and their socket (DEC-113: AM4 from 2020, AM5, LGA1200, LGA1700, LGA1851), with the
/// workstation (W), business (Q) and embedded (E suffix, R680E) chipsets of those sockets.
pub const CHIPSETS: [(&str, &str); 42] = [
    ("A520", "AM4"),
    ("B550", "AM4"),
    ("X570", "AM4"),
    ("A620", "AM5"),
    ("B650", "AM5"),
    ("B650E", "AM5"),
    ("X670", "AM5"),
    ("X670E", "AM5"),
    ("B840", "AM5"),
    ("B850", "AM5"),
    ("X870", "AM5"),
    ("X870E", "AM5"),
    ("H410", "LGA1200"),
    ("B460", "LGA1200"),
    ("H470", "LGA1200"),
    ("Z490", "LGA1200"),
    ("H510", "LGA1200"),
    ("B560", "LGA1200"),
    ("H570", "LGA1200"),
    ("Z590", "LGA1200"),
    ("W480", "LGA1200"),
    ("W480E", "LGA1200"),
    ("Q470", "LGA1200"),
    ("Q470E", "LGA1200"),
    ("W580", "LGA1200"),
    ("Q570", "LGA1200"),
    ("H610", "LGA1700"),
    ("B660", "LGA1700"),
    ("H670", "LGA1700"),
    ("Z690", "LGA1700"),
    ("B760", "LGA1700"),
    ("H770", "LGA1700"),
    ("Z790", "LGA1700"),
    ("W680", "LGA1700"),
    ("Q670", "LGA1700"),
    ("Q670E", "LGA1700"),
    ("R680E", "LGA1700"),
    ("H810", "LGA1851"),
    ("B860", "LGA1851"),
    ("Z890", "LGA1851"),
    ("Q870", "LGA1851"),
    ("W880", "LGA1851"),
];

/// Per-module capacities (GiB) that a board's maximum divided by its slot count may give.
const MODULE_GIB: [u32; 9] = [4, 8, 16, 24, 32, 48, 64, 96, 128];

/// One output row; `None` fields are written as `-`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub product: String,
    pub chipset: String,
    pub socket: String,
    pub memory: Option<String>,
    pub slots: Option<u32>,
    pub max_gib: Option<u32>,
    pub bios: Option<(String, String)>,
    /// The product is the SMBIOS type 2 product as the vendor's firmware or update tool reports it (or as the
    /// vendor's established convention gives it: ASUS, MSI, Gigabyte, ASRock); `false` for a product taken from a
    /// naming convention or the model name that nobody has read in SMBIOS.
    pub verified: bool,
}

/// A vendor's rows with their as-of date.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub vendor: Vendor,
    pub as_of: String,
    pub rows: Vec<Row>,
}

/// The match key of a product: upper case without white space (Perfy compares SMBIOS products the same way).
pub fn match_key(product: &str) -> String {
    product
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// The product with runs of spaces collapsed, if it is a plausible SMBIOS board name: ASCII letters, digits,
/// spaces and `-_.()/+&,'`, starting with a letter or digit, 2 to [`MAX_PRODUCT`] characters.
fn clean_product(text: &str) -> Option<String> {
    let s = text.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
    let ok = (2..=MAX_PRODUCT).contains(&s.len())
        && s.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" -_.()/+&,'".contains(&b));
    ok.then_some(s)
}

fn clean_version(text: &str) -> Option<&str> {
    let ok = (1..=MAX_VERSION).contains(&text.len())
        && text
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    ok.then_some(text)
}

fn number(text: &str) -> Option<u32> {
    (!text.is_empty() && text.len() <= 5 && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

/// The host of an `https` URL on one of the vendor's domains.
fn source_ok(v: &Vendor, url: &str) -> bool {
    url.strip_prefix("https://")
        .and_then(|rest| rest.split('/').next())
        .is_some_and(|host| v.domains.contains(&host))
}

/// The socket of a chipset in scope.
pub fn socket_of(chipset: &str) -> Option<&'static str> {
    CHIPSETS
        .iter()
        .find(|(c, _)| *c == chipset)
        .map(|(_, s)| *s)
}

/// A validated vendor input: its block and every drop or merge, one line each.
#[derive(Debug)]
pub struct Parsed {
    pub block: Block,
    pub notes: Vec<String>,
    /// By match key, whether an input row stated a memory type, a slot count and a maximum (an implausible or
    /// conflicting value was stated too).
    stated: BTreeMap<String, [bool; 3]>,
}

/// Validates and normalises a vendor's input TSV against `as_of` (days). Structural problems are errors; content
/// problems drop the row or the field and are listed in [`Parsed::notes`].
pub fn parse_input(v: &Vendor, text: &str, as_of: i64) -> Result<Parsed, Vec<String>> {
    let mut lines = text.lines();
    let width = match lines.next() {
        Some(INPUT_HEADER) => 11,
        Some(INPUT_HEADER_VERIFIED) => 12,
        _ => {
            return Err(vec![format!(
                "{}: the header is not the 11 board columns {INPUT_HEADER:?} or the 12 columns \
                 {INPUT_HEADER_VERIFIED:?}",
                v.name
            )]);
        }
    };
    let mut errors = Vec::new();
    let mut notes = Vec::new();
    let mut rows: Vec<Row> = Vec::new();
    let mut stated: BTreeMap<String, [bool; 3]> = BTreeMap::new();
    let mut count = 0usize;
    let min_bios = days_from_civil(2019, 1, 1);
    for (i, line) in lines.enumerate() {
        let n = i + 2;
        if line.is_empty() {
            continue;
        }
        count += 1;
        let f: Vec<&str> = line.split('\t').collect();
        let (cols, extra) = f.split_at(f.len().min(11));
        let (
            [
                vendor,
                model,
                product,
                chipset,
                socket,
                memory,
                slots,
                max,
                version,
                date,
                url,
            ],
            true,
        ) = (cols, f.len() == width)
        else {
            errors.push(format!(
                "{} line {n}: {} fields, not {width}",
                v.name,
                f.len()
            ));
            continue;
        };
        if *vendor != v.name {
            errors.push(format!("{} line {n}: vendor {vendor:?}", v.name));
            continue;
        }
        let verified = match extra {
            [] | ["yes"] => !product.is_empty(),
            ["no"] => false,
            other => {
                errors.push(format!(
                    "{} line {n}: smbios_verified {other:?}, not yes or no",
                    v.name
                ));
                continue;
            }
        };
        let mut drop = |why: String| notes.push(format!("{} line {n}: dropped, {why}", v.name));
        // Without an SMBIOS product the row is stored under its model name, unverified.
        let named = if product.is_empty() { model } else { product };
        let Some(product) = clean_product(named) else {
            drop(format!(
                "SMBIOS product {:?} is not a plain ASCII board name of at most {MAX_PRODUCT} characters",
                named.chars().take(80).collect::<String>()
            ));
            continue;
        };
        let Some(chip_socket) = socket_of(chipset) else {
            drop(format!("{product}: chipset {chipset:?} is not in scope"));
            continue;
        };
        if *socket != chip_socket {
            drop(format!(
                "{product}: socket {socket:?} is not the {chipset} socket {chip_socket}"
            ));
            continue;
        }
        if !source_ok(v, url) {
            drop(format!(
                "{product}: source {url:?} is not https on {}",
                v.domains.join(", ")
            ));
            continue;
        }
        let seen = stated.entry(match_key(&product)).or_default();
        for (s, value) in seen.iter_mut().zip([memory, slots, max]) {
            *s |= !matches!(*value, "" | "-");
        }
        let mut field = |what: &str, value: &str| {
            notes.push(format!(
                "{} line {n}: {product}: {what} {value:?} emptied",
                v.name
            ))
        };
        let memory = match *memory {
            "" | "-" => None,
            "DDR4" if matches!(chip_socket, "AM4" | "LGA1200" | "LGA1700") => {
                Some("DDR4".to_owned())
            }
            "DDR5" if matches!(chip_socket, "AM5" | "LGA1851" | "LGA1700") => {
                Some("DDR5".to_owned())
            }
            other => {
                field("memory type", other);
                None
            }
        };
        let slots = match *slots {
            "" | "-" => None,
            s => match number(s).filter(|n| (1..=8).contains(n)) {
                Some(n) => Some(n),
                None => {
                    field("slot count", s);
                    None
                }
            },
        };
        let max_gib = match *max {
            "" | "-" => None,
            s => {
                let plausible = number(s).filter(|&m| {
                    (4..=1024).contains(&m)
                        && slots.is_none_or(|n| m % n == 0 && MODULE_GIB.contains(&(m / n)))
                });
                if plausible.is_none() {
                    field("maximum memory (GiB)", s);
                }
                plausible
            }
        };
        let bios = match (*version, *date) {
            ("" | "-", "" | "-") => None,
            (ver, d) => match (clean_version(ver), iso_days(d)) {
                (Some(ver), Some(days)) if days >= min_bios && days <= as_of => {
                    Some((ver.to_owned(), (*d).to_owned()))
                }
                (Some(_), Some(days)) if days > as_of => {
                    field(
                        "BIOS release dated after the as-of date",
                        &format!("{ver} {d}"),
                    );
                    None
                }
                _ => {
                    field("BIOS release", &format!("{ver} {d}"));
                    None
                }
            },
        };
        rows.push(Row {
            product,
            chipset: (*chipset).to_owned(),
            socket: chip_socket.to_owned(),
            memory,
            slots,
            max_gib,
            bios,
            verified,
        });
    }
    if count > MAX_ROWS {
        errors.push(format!("{}: {count} rows, more than {MAX_ROWS}", v.name));
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let rows = merge(v, rows, &mut notes);
    Ok(Parsed {
        block: Block {
            vendor: *v,
            as_of: iso_text(as_of),
            rows,
        },
        notes,
        stated,
    })
}

/// The BIOS line of an MSI BIOS version, the digit before the dot (`1` in `1.A50`): one MS code can carry a different
/// board per line. `None` for the other vendors and without a release.
fn bios_line(v: &Vendor, r: &Row) -> Option<char> {
    let (version, _) = r.bios.as_ref().filter(|_| v.name == "MSI")?;
    version.chars().next().filter(char::is_ascii_digit)
}

/// An empty memory field keeps the committed value of the same board: the memory type, slot count and maximum of a
/// released board do not change, and a refresh may not read them again (MSI's are in user guides of several GB in
/// all). The same board is the same product and chipset and, for MSI, the same BIOS line; a field that the input
/// states keeps the input's value, and when that differs from the committed one the board was revised and none of the
/// committed values is added. Returns the number of boards that keep a value.
fn keep_memory(p: &mut Parsed, committed: &Block) -> usize {
    let old: BTreeMap<String, &Row> = committed
        .rows
        .iter()
        .map(|r| (match_key(&r.product), r))
        .collect();
    let v = p.block.vendor;
    let mut boards = 0usize;
    for row in &mut p.block.rows {
        let key = match_key(&row.product);
        let Some(old) = old
            .get(&key)
            .filter(|o| o.chipset == row.chipset && bios_line(&v, o) == bios_line(&v, row))
        else {
            continue;
        };
        let [memory, slots, max] = p.stated.get(&key).copied().unwrap_or_default();
        let revised = (memory && old.memory.is_some() && old.memory != row.memory)
            || (slots && old.slots.is_some() && old.slots != row.slots)
            || (max && old.max_gib.is_some() && old.max_gib != row.max_gib);
        if revised {
            continue;
        }
        let before = row.clone();
        if !memory {
            row.memory.clone_from(&old.memory);
        }
        if !slots {
            row.slots = old.slots;
        }
        if !max {
            row.max_gib = old.max_gib;
        }
        boards += usize::from(*row != before);
    }
    boards
}

/// The boards whose chipset differs from the committed one: a released board keeps its chipset, so one of the two
/// readings is wrong (a page of the vendor, or the fetcher).
fn other_chipsets(committed: &Block, new: &Block) -> Option<String> {
    let old: BTreeMap<String, &str> = committed
        .rows
        .iter()
        .map(|r| (match_key(&r.product), r.chipset.as_str()))
        .collect();
    let changed: Vec<String> = new
        .rows
        .iter()
        .filter_map(|r| {
            let was = *old.get(&match_key(&r.product))?;
            (was != r.chipset).then(|| format!("{} ({}, was {was})", r.product, r.chipset))
        })
        .collect();
    (!changed.is_empty()).then(|| {
        format!(
            "{}: {} boards name another chipset than the committed row: {}",
            new.vendor.name,
            changed.len(),
            changed.join(", ")
        )
    })
}

/// The rows of a block for [`losses`], by match key.
fn listed(b: &Block) -> Listed {
    b.rows
        .iter()
        .map(|r| {
            let date = r.bios.as_ref().map(|(_, d)| d.clone());
            (match_key(&r.product), (r.product.clone(), date))
        })
        .collect()
}

/// Merges rows with the same match key: equal fields are kept, differing ones emptied; two chipsets drop the
/// product. Rows come out sorted by match key.
fn merge(v: &Vendor, rows: Vec<Row>, notes: &mut Vec<String>) -> Vec<Row> {
    let mut groups: BTreeMap<String, Vec<Row>> = BTreeMap::new();
    for r in rows {
        groups.entry(match_key(&r.product)).or_default().push(r);
    }
    let mut out = Vec::new();
    for (_, group) in groups {
        let mut it = group.into_iter();
        let Some(mut first) = it.next() else {
            continue;
        };
        let mut conflict = false;
        let mut merged = false;
        for r in it {
            merged = true;
            if r.chipset != first.chipset {
                conflict = true;
                break;
            }
            if r.memory != first.memory {
                first.memory = None;
            }
            if r.slots != first.slots {
                first.slots = None;
            }
            if r.max_gib != first.max_gib {
                first.max_gib = None;
            }
            if r.bios != first.bios {
                first.bios = None;
            }
            // The rows share the product (without case or spaces): it is verified when any of them read it in
            // SMBIOS (Maxsun board revisions report one product), and the verified spelling is kept.
            if r.verified && !first.verified {
                first.product = r.product;
                first.verified = true;
            }
        }
        if conflict {
            notes.push(format!(
                "{}: dropped, {} is listed under two chipsets",
                v.name, first.product
            ));
            continue;
        }
        if merged {
            notes.push(format!(
                "{}: {} is listed more than once; merged, differing fields emptied",
                v.name, first.product
            ));
        }
        out.push(first);
    }
    out
}

/// The blocks of a committed `boards.tsv` (to keep a vendor whose input is absent).
pub fn parse_output(text: &str) -> Result<Vec<Block>, String> {
    let mut blocks: Vec<Block> = Vec::new();
    let opt = |s: &str| (s != "-").then(|| s.to_owned());
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(AS_OF) {
            let f: Vec<&str> = rest.split('\t').collect();
            let v = f
                .first()
                .and_then(|n| VENDORS.iter().find(|v| v.name == *n))
                .ok_or_else(|| format!("unknown vendor in {line:?}"))?;
            let as_of = f
                .get(1)
                .filter(|d| iso_days(d).is_some())
                .ok_or_else(|| format!("bad as_of in {line:?}"))?;
            blocks.push(Block {
                vendor: *v,
                as_of: (*as_of).to_owned(),
                rows: Vec::new(),
            });
        } else if line.starts_with('#') || line.starts_with("vendor\t") || line.is_empty() {
            // Comments and the column line (this one's or the 9 columns' before product_verified).
            continue;
        } else {
            let f: Vec<&str> = line.split('\t').collect();
            // 9 fields: a file written before the product_verified column (every product verified).
            let (cols, extra) = f.split_at(f.len().min(9));
            let (
                [
                    vendor,
                    product,
                    chipset,
                    socket,
                    memory,
                    slots,
                    max,
                    version,
                    date,
                ],
                [] | ["yes" | "no"],
            ) = (cols, extra)
            else {
                return Err(format!("not 10 fields: {line:?}"));
            };
            let b = blocks
                .iter_mut()
                .find(|b| b.vendor.name == *vendor)
                .ok_or_else(|| format!("row of a vendor without an as_of line: {line:?}"))?;
            b.rows.push(Row {
                product: (*product).to_owned(),
                chipset: (*chipset).to_owned(),
                socket: (*socket).to_owned(),
                memory: opt(memory),
                slots: number(slots),
                max_gib: number(max),
                bios: opt(version).zip(opt(date)),
                verified: extra != ["no"],
            });
        }
    }
    Ok(blocks)
}

/// The text of `boards.tsv` for the blocks, in the order of [`VENDORS`], rows sorted by match key.
pub fn render(blocks: &[Block]) -> String {
    let mut out = String::from(
        "# Retail board facts (DEC-113): per board, as its vendor reports it in SMBIOS type 2 (board.product), the\n\
         # chipset and socket, the memory type, slot count and maximum capacity (GiB) from the vendor's specification,\n\
         # and the newest non-beta BIOS release the vendor listed on the as-of date (a lower bound). \"-\" = not\n\
         # stated. product_verified: \"no\" when the product is a naming convention or the model name that was not\n\
         # read in SMBIOS. Facts only, from official vendor sources named per vendor below. Generated by\n\
         # `cargo xtask facts` from scripts/dev/facts; do not edit.\n",
    );
    let mut ordered: Vec<&Block> = blocks.iter().collect();
    ordered.sort_by_key(|b| VENDORS.iter().position(|v| v.name == b.vendor.name));
    for b in &ordered {
        out.push_str(&format!(
            "{AS_OF}{}\t{}\t{}\n",
            b.vendor.name, b.as_of, b.vendor.source
        ));
    }
    out.push_str(OUTPUT_COLUMNS);
    out.push('\n');
    let dash = |s: Option<String>| s.unwrap_or_else(|| "-".to_owned());
    for b in &ordered {
        let mut rows: Vec<&Row> = b.rows.iter().collect();
        rows.sort_by_key(|r| match_key(&r.product));
        for r in rows {
            let (version, date) = r.bios.clone().unzip();
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                b.vendor.name,
                r.product,
                r.chipset,
                r.socket,
                dash(r.memory.clone()),
                dash(r.slots.map(|n| n.to_string())),
                dash(r.max_gib.map(|n| n.to_string())),
                dash(version),
                dash(date),
                if r.verified { "yes" } else { "no" },
            ));
        }
    }
    out
}

/// Counts per socket and the share of rows with each optional column, for the build summary.
pub fn summary(b: &Block) -> String {
    let mut sockets: BTreeMap<&str, usize> = BTreeMap::new();
    for r in &b.rows {
        *sockets.entry(r.socket.as_str()).or_default() += 1;
    }
    let n = b.rows.len().max(1);
    let pct = |k: usize| format!("{:.1} %", 100.0 * k as f64 / n as f64);
    format!(
        "{}: {} boards as of {} ({}); memory type {}, slots {}, maximum {}, BIOS {}, product verified {}",
        b.vendor.name,
        b.rows.len(),
        b.as_of,
        sockets
            .iter()
            .map(|(s, k)| format!("{s} {k}"))
            .collect::<Vec<_>>()
            .join(", "),
        pct(b.rows.iter().filter(|r| r.memory.is_some()).count()),
        pct(b.rows.iter().filter(|r| r.slots.is_some()).count()),
        pct(b.rows.iter().filter(|r| r.max_gib.is_some()).count()),
        pct(b.rows.iter().filter(|r| r.bios.is_some()).count()),
        pct(b.rows.iter().filter(|r| r.verified).count()),
    )
}

/// The as-of date of a vendor input: `--as-of`, else the vendor folder's `as_of.txt`.
fn as_of_of(v: &Vendor, dir: &Path, given: &[(String, i64)]) -> Result<i64, String> {
    if let Some((_, d)) = given.iter().find(|(n, _)| n == v.name) {
        return Ok(*d);
    }
    as_of_file(dir)
        .map_err(|e| format!("{}: {e}", v.name))?
        .ok_or_else(|| {
            format!(
                "{}: no as_of.txt in {}; pass --as-of {}=<yyyy-mm-dd>",
                v.name,
                dir.display(),
                v.name
            )
        })
}

/// Builds the blocks from the inputs under `input` and the committed `previous` text.
pub fn build(
    input: &Path,
    previous: Option<&str>,
    as_of: &[(String, i64)],
    today: i64,
) -> Result<(Vec<Block>, Vec<String>), Vec<String>> {
    let kept = match previous.map(parse_output).transpose() {
        Ok(k) => k.unwrap_or_default(),
        Err(e) => {
            return Err(vec![format!(
                "the committed boards file does not parse: {e}"
            )]);
        }
    };
    let mut blocks = Vec::new();
    let mut notes = Vec::new();
    let mut errors = Vec::new();
    for v in &VENDORS {
        let dir = v.dir.split('/').fold(input.to_path_buf(), |p, c| p.join(c));
        let tsv = dir.join(v.file);
        if std::fs::metadata(&tsv).is_ok_and(|m| m.len() > MAX_INPUT) {
            errors.push(format!(
                "{}: {} is larger than {MAX_INPUT} bytes",
                v.name,
                tsv.display()
            ));
            continue;
        }
        let committed = kept.iter().find(|b| b.vendor.name == v.name);
        let mut keep = |notes: &mut Vec<String>, why: String| match committed {
            Some(b) => {
                notes.push(format!(
                    "{}: {why}; kept {} boards as of {} from the committed file",
                    v.name,
                    b.rows.len(),
                    b.as_of
                ));
                blocks.push(b.clone());
            }
            None => notes.push(format!("{}: {why} and no committed rows", v.name)),
        };
        let Some(text) = std::fs::read_to_string(&tsv).ok().filter(|t| has_rows(t)) else {
            keep(
                &mut notes,
                format!("no input with rows at {}", tsv.display()),
            );
            continue;
        };
        let date = match as_of_of(v, &dir, as_of) {
            Ok(d) => d,
            Err(e) => {
                errors.push(e);
                continue;
            }
        };
        if date > today {
            errors.push(format!(
                "{}: as-of date {} is after today",
                v.name,
                iso_text(date)
            ));
            continue;
        }
        match parse_input(v, &text, date) {
            Ok(p) if p.block.rows.is_empty() => {
                notes.extend(p.notes);
                keep(&mut notes, "the input has no usable row".to_owned());
            }
            Ok(mut p) => {
                notes.append(&mut p.notes);
                if let Some(old) = committed {
                    let boards = keep_memory(&mut p, old);
                    if boards > 0 {
                        notes.push(format!(
                            "{}: {boards} boards keep a committed memory type, slot count or maximum that the input \
                             does not state",
                            v.name
                        ));
                    }
                    notes.extend(losses(v.name, &listed(old), &listed(&p.block)));
                    notes.extend(other_chipsets(old, &p.block));
                }
                notes.push(summary(&p.block));
                blocks.push(p.block);
            }
            Err(e) => errors.extend(e),
        }
    }
    if errors.is_empty() {
        Ok((blocks, notes))
    } else {
        Err(errors)
    }
}

#[cfg(test)]
#[path = "boards_tests.rs"]
mod tests;
