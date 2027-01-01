//! `cargo xtask facts`: builds the committed OEM system BIOS facts, `crates/perfy-analyze/data/oem.tsv`
//! (DEC-113), from the TSVs that the fetchers of `scripts/dev/facts` write (one per vendor, by default
//! `target/facts/oem/<vendor>/<vendor>.tsv`), then the retail board facts `boards.tsv` ([`crate::boards`]).
//!
//! Every input row is validated: the vendor, the key's form per vendor, ASCII-printable text within length
//! caps, an ISO BIOS date not before 2000, an `https` source on the vendor's catalog domains, no duplicate
//! key. A row that fails is an error: nothing is dropped silently. A BIOS date after the as-of date (a vendor
//! catalog error) keeps the row with `-` as BIOS fields and is named in the file's header and in the output.
//! A vendor without an input file, or whose input has no row (a fetcher that found nothing), keeps its rows and
//! as-of date from the committed file. The as-of date of a vendor is `--as-of <Vendor>=<date>`, else the date in
//! `as_of.txt` beside its TSV (Dell: the date the catalog itself states, since the vendor may leave an old catalog
//! on its server), else the modification date (UTC) of its downloaded catalog in `raw\`. What an input loses against
//! the committed file is reported: rows, BIOS releases, and releases older than the committed ones.
//! The file is at most 256 KB; a larger result is an error that states the size.
//!
//! `cargo xtask facts --dates` builds nothing: it prints every built-in fact with an end date ([`crate::factdates`]).

use crate::perfycsv::{civil_from_days, days_from_civil};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// The size limit of the committed file (DEC-113).
pub const MAX_BYTES: usize = 256 * 1024;
const MAX_MODEL: usize = 400;
const MAX_VERSION: usize = 40;
const MAX_ROWS: usize = 5000;
const INPUT_HEADER: &str = "vendor\tkey\tmodel\tbios_version\tbios_date\tsource_url";
const OUTPUT_COLUMNS: &str = "vendor\tkey\tmodel\tbios_version\tbios_date\tsource";
/// The header line prefix of a vendor's as-of date: `# as_of<TAB>HP<TAB>2026-10-06<TAB><source>`.
const AS_OF: &str = "# as_of\t";
/// The header line prefix of the day a catalog that states its own, earlier date was read:
/// `# read_on<TAB>Dell<TAB>2027-01-01`. A catalog that was more than 120 days old on that day is a lower bound only
/// (`perfy_analyze::advice::facts::Fact::is_lower_bound_only`), which a package build does not refuse.
const READ_ON: &str = "# read_on\t";
const FUTURE: &str = "# future_bios\t";

/// A vendor of the OEM facts: its name in the files, its catalog, the domains its rows may cite and the file
/// in `raw\` whose modification date is the as-of date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Vendor {
    pub name: &'static str,
    pub dir: &'static str,
    pub source: &'static str,
    pub domains: &'static [&'static str],
    pub catalog: &'static str,
    /// The key alphabet: hexadecimal digits (Dell system ID, HP platform ID) or upper-case alphanumerics
    /// (Lenovo machine type); 4 characters.
    pub hex_key: bool,
}

pub const VENDORS: [Vendor; 3] = [
    Vendor {
        name: "Dell",
        dir: "dell",
        source: "Dell CatalogPC.cab (downloads.dell.com/catalog)",
        domains: &["downloads.dell.com", "dl.dell.com"],
        catalog: "raw/CatalogPC.cab",
        hex_key: true,
    },
    Vendor {
        name: "HP",
        dir: "hp",
        source: "HP Image Assistant platform list and ftp.hp.com/pub/pcbios",
        domains: &["ftp.hp.com", "hpia.hpcloud.hp.com"],
        catalog: "raw/platformList.cab",
        hex_key: true,
    },
    Vendor {
        name: "Lenovo",
        dir: "lenovo",
        source: "Lenovo CDRT catalogv2.xml (download.lenovo.com/cdrt)",
        domains: &["download.lenovo.com"],
        catalog: "raw/catalogv2.xml",
        hex_key: false,
    },
];

/// One output row: vendor, key, model, BIOS version, BIOS date and source domain (`-` for the last three when
/// no BIOS release is claimed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub key: String,
    pub model: String,
    pub version: String,
    pub date: String,
    pub source: String,
}

/// A vendor's rows with their as-of date.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub vendor: Vendor,
    pub as_of: String,
    /// The day the catalog was read, when that is after its as-of date.
    pub read_on: Option<String>,
    pub rows: Vec<Row>,
    /// Keys whose catalog BIOS date is after the as-of date, with that date.
    pub future: Vec<(String, String)>,
}

/// Days since 1970-01-01 of an ISO date `yyyy-mm-dd`, if valid.
pub fn iso_days(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let s = text.get(r)?;
        s.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| s.parse().ok())?
    };
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    if !(1..=12).contains(&m) || d < 1 {
        return None;
    }
    let days = days_from_civil(y, m, d);
    (civil_from_days(days) == (y, m, d)).then_some(days)
}

/// The ISO text of a day count.
pub fn iso_text(days: i64) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

fn printable(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| (0x20..0x7f).contains(&b)) && s.trim() == s
}

fn valid_key(v: &Vendor, key: &str) -> bool {
    key.len() == 4
        && key.bytes().all(|b| {
            b.is_ascii_digit()
                || if v.hex_key {
                    (b'A'..=b'F').contains(&b)
                } else {
                    b.is_ascii_uppercase()
                }
        })
}

/// The host of an `https` URL on one of the vendor's domains.
fn source_domain(v: &Vendor, url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split('/').next()?;
    v.domains.contains(&host).then(|| host.to_owned())
}

/// Validates a vendor's input TSV against `as_of` (days); every problem is returned, nothing is dropped.
pub fn parse_input(v: &Vendor, text: &str, as_of: i64) -> Result<Block, Vec<String>> {
    let mut errors = Vec::new();
    let mut lines = text.lines();
    if lines.next() != Some(INPUT_HEADER) {
        return Err(vec![format!(
            "{}: the header is not {INPUT_HEADER:?}",
            v.name
        )]);
    }
    let mut rows = Vec::new();
    let mut future = Vec::new();
    let mut keys = BTreeSet::new();
    for (i, line) in lines.enumerate() {
        let n = i + 2;
        let f: Vec<&str> = line.split('\t').collect();
        let [vendor, key, model, version, date, url] = f.as_slice() else {
            errors.push(format!("{} line {n}: {} fields, not 6", v.name, f.len()));
            continue;
        };
        let mut bad = |what: &str| errors.push(format!("{} line {n}: {what}", v.name));
        if *vendor != v.name {
            bad(&format!("vendor {vendor:?}"));
            continue;
        }
        if !valid_key(v, key) {
            bad(&format!(
                "key {key:?} is not 4 {}",
                if v.hex_key {
                    "hexadecimal digits"
                } else {
                    "upper-case letters or digits"
                }
            ));
            continue;
        }
        if !keys.insert((*key).to_owned()) {
            bad(&format!("duplicate key {key}"));
            continue;
        }
        if !printable(model) || model.len() > MAX_MODEL {
            bad(&format!(
                "model of {key} is empty, not ASCII-printable or longer than {MAX_MODEL}"
            ));
            continue;
        }
        let none = [*version, *date, *url] == ["-", "-", "-"];
        let mut row = Row {
            key: (*key).to_owned(),
            model: (*model).to_owned(),
            version: "-".to_owned(),
            date: "-".to_owned(),
            source: "-".to_owned(),
        };
        if !none {
            if !printable(version) || version.len() > MAX_VERSION || *version == "-" {
                bad(&format!(
                    "BIOS version of {key} is not ASCII-printable or longer than {MAX_VERSION}"
                ));
                continue;
            }
            let Some(days) = iso_days(date).filter(|&d| d >= days_from_civil(2000, 1, 1)) else {
                bad(&format!(
                    "BIOS date of {key} {date:?} is not an ISO date from 2000 on"
                ));
                continue;
            };
            let Some(domain) = source_domain(v, url) else {
                bad(&format!(
                    "source of {key} {url:?} is not https on {}",
                    v.domains.join(", ")
                ));
                continue;
            };
            if days > as_of {
                future.push(((*key).to_owned(), (*date).to_owned()));
            } else {
                row.version = (*version).to_owned();
                row.date = (*date).to_owned();
                row.source = domain;
            }
        }
        rows.push(row);
    }
    if rows.len() > MAX_ROWS {
        errors.push(format!(
            "{}: {} rows, more than {MAX_ROWS}",
            v.name,
            rows.len()
        ));
    }
    if errors.is_empty() {
        Ok(Block {
            vendor: *v,
            as_of: iso_text(as_of),
            read_on: None,
            rows,
            future,
        })
    } else {
        Err(errors)
    }
}

/// Whether an input TSV has a row below its header. A fetcher whose vendor changed its site can find nothing and
/// write the header alone: that input counts as absent, so that the vendor keeps its committed rows.
pub fn has_rows(text: &str) -> bool {
    text.lines().skip(1).any(|l| !l.trim().is_empty())
}

/// The date in the `as_of.txt` of an input folder: `None` when there is no such file, an error when it holds no date.
pub fn as_of_file(dir: &Path) -> Result<Option<i64>, String> {
    let file = dir.join("as_of.txt");
    match std::fs::read_to_string(&file) {
        Ok(text) => iso_days(text.trim())
            .map(Some)
            .ok_or_else(|| format!("{} is not an ISO date", file.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", file.display())),
    }
}

/// A row as [`losses`] compares it: its name and the date of its BIOS release.
pub type Listed = BTreeMap<String, (String, Option<String>)>;

/// What a vendor's new rows lose against the committed ones, for the review of a refresh, one note per kind: rows
/// that are gone, BIOS releases that are gone, and BIOS releases older than the committed ones (withdrawn, or a
/// fetcher that reads the wrong one).
pub fn losses(vendor: &str, committed: &Listed, new: &Listed) -> Vec<String> {
    let mut gone = Vec::new();
    let mut without = Vec::new();
    let mut older = Vec::new();
    for (key, (name, date)) in committed {
        match (new.get(key), date) {
            (None, _) => gone.push(name.clone()),
            (Some((_, None)), Some(_)) => without.push(name.clone()),
            (Some((_, Some(n))), Some(d)) if n < d => older.push(format!("{name} ({n}, was {d})")),
            _ => {}
        }
    }
    [
        ("committed rows are not in the input", gone),
        ("rows lose their BIOS release", without),
        (
            "rows list an older BIOS release than the committed one",
            older,
        ),
    ]
    .into_iter()
    .filter(|(_, names)| !names.is_empty())
    .map(|(what, names)| format!("{vendor}: {} {what}: {}", names.len(), names.join(", ")))
    .collect()
}

/// The blocks of a committed `oem.tsv` (to keep a vendor whose input is absent).
pub fn parse_output(text: &str) -> Result<Vec<Block>, String> {
    let mut blocks: Vec<Block> = Vec::new();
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
                read_on: None,
                rows: Vec::new(),
                future: Vec::new(),
            });
        } else if let Some(rest) = line.strip_prefix(READ_ON) {
            let (vendor, day) = rest
                .split_once('\t')
                .filter(|(_, d)| iso_days(d).is_some())
                .ok_or_else(|| format!("bad read_on in {line:?}"))?;
            blocks
                .iter_mut()
                .find(|b| b.vendor.name == vendor)
                .ok_or_else(|| format!("read_on of a vendor without an as_of line: {line:?}"))?
                .read_on = Some(day.to_owned());
        } else if let Some(rest) = line.strip_prefix(FUTURE) {
            let f: Vec<&str> = rest.split('\t').collect();
            if let [vendor, key, date] = f.as_slice()
                && let Some(b) = blocks.iter_mut().find(|b| b.vendor.name == *vendor)
            {
                b.future.push(((*key).to_owned(), (*date).to_owned()));
            }
        } else if line.starts_with('#') || line == OUTPUT_COLUMNS || line.is_empty() {
            continue;
        } else {
            let f: Vec<&str> = line.split('\t').collect();
            let [vendor, key, model, version, date, source] = f.as_slice() else {
                return Err(format!("not 6 fields: {line:?}"));
            };
            let b = blocks
                .iter_mut()
                .find(|b| b.vendor.name == *vendor)
                .ok_or_else(|| format!("row of a vendor without an as_of line: {line:?}"))?;
            b.rows.push(Row {
                key: (*key).to_owned(),
                model: (*model).to_owned(),
                version: (*version).to_owned(),
                date: (*date).to_owned(),
                source: (*source).to_owned(),
            });
        }
    }
    Ok(blocks)
}

/// The text of `oem.tsv` for the blocks, in the order of [`VENDORS`], rows sorted by key.
pub fn render(blocks: &[Block]) -> String {
    let mut out = String::from(
        "# OEM system BIOS facts (DEC-113): the newest BIOS release that each vendor's official update catalog\n\
         # lists per system, keyed by the vendor's system key (Dell system ID = SMBIOS type 1 SKU; HP platform ID =\n\
         # SMBIOS type 2 product; Lenovo machine type = first 4 characters of the type 1 product name). A row with\n\
         # \"-\" as BIOS fields names the system without a BIOS claim. A BIOS fact is a lower bound (\"at least this\n\
         # release existed on the as-of date\"). \"read_on\" is the day a catalog that states its own date was read.\n\
         # Generated by `cargo xtask facts` from scripts/dev/facts; do not edit.\n",
    );
    let mut ordered: Vec<&Block> = blocks.iter().collect();
    ordered.sort_by_key(|b| VENDORS.iter().position(|v| v.name == b.vendor.name));
    for b in &ordered {
        out.push_str(&format!(
            "{AS_OF}{}\t{}\t{}\n",
            b.vendor.name, b.as_of, b.vendor.source
        ));
        if let Some(day) = &b.read_on {
            out.push_str(&format!("{READ_ON}{}\t{day}\n", b.vendor.name));
        }
    }
    for b in &ordered {
        for (key, date) in &b.future {
            out.push_str(&format!("{FUTURE}{}\t{key}\t{date}\n", b.vendor.name));
        }
    }
    out.push_str(OUTPUT_COLUMNS);
    out.push('\n');
    for b in &ordered {
        let mut rows: Vec<&Row> = b.rows.iter().collect();
        rows.sort_by(|x, y| x.key.cmp(&y.key));
        for r in rows {
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\t{}\n",
                b.vendor.name, r.key, r.model, r.version, r.date, r.source
            ));
        }
    }
    out
}

/// The rows of a block for [`losses`], by key.
fn listed(b: &Block) -> Listed {
    b.rows
        .iter()
        .map(|r| {
            let date = (r.date != "-").then(|| r.date.clone());
            (r.key.clone(), (r.key.clone(), date))
        })
        .collect()
}

/// Today's UTC date as days since 1970-01-01.
pub fn today() -> i64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    i64::try_from(secs / 86_400).unwrap_or(0)
}

fn mtime_days(path: &Path) -> Option<i64> {
    let t = std::fs::metadata(path).ok()?.modified().ok()?;
    let secs = t.duration_since(UNIX_EPOCH).ok()?.as_secs();
    i64::try_from(secs / 86_400).ok()
}

struct Options {
    input: PathBuf,
    out: PathBuf,
    boards_in: PathBuf,
    boards_out: PathBuf,
    as_of: Vec<(String, i64)>,
}

fn options(args: &[String], root: &Path) -> Result<Options, String> {
    let data = root.join("crates").join("perfy-analyze").join("data");
    let mut o = Options {
        input: root.join("target").join("facts").join("oem"),
        out: data.join("oem.tsv"),
        boards_in: root.join("target").join("facts"),
        boards_out: data.join("boards.tsv"),
        as_of: Vec::new(),
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{a} needs a value"))
        };
        match a.as_str() {
            "--in" => o.input = PathBuf::from(value()?),
            "--out" => o.out = PathBuf::from(value()?),
            "--boards-in" => o.boards_in = PathBuf::from(value()?),
            "--boards-out" => o.boards_out = PathBuf::from(value()?),
            "--as-of" => {
                let v = value()?;
                let (name, date) = v
                    .split_once('=')
                    .ok_or("--as-of takes <Vendor>=<yyyy-mm-dd>")?;
                let days = iso_days(date).ok_or_else(|| format!("--as-of {v}: not an ISO date"))?;
                if !VENDORS.iter().any(|x| x.name == name)
                    && !crate::boards::VENDORS.iter().any(|x| x.name == name)
                {
                    return Err(format!("--as-of {v}: unknown vendor"));
                }
                o.as_of.push((name.to_owned(), days));
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    Ok(o)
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
        Err(e) => return Err(vec![format!("the committed file does not parse: {e}")]),
    };
    let mut blocks = Vec::new();
    let mut notes = Vec::new();
    let mut errors = Vec::new();
    for v in &VENDORS {
        let dir = input.join(v.dir);
        let tsv = dir.join(format!("{}.tsv", v.dir));
        let committed = kept.iter().find(|b| b.vendor.name == v.name);
        let Some(text) = std::fs::read_to_string(&tsv).ok().filter(|t| has_rows(t)) else {
            match committed {
                Some(b) => {
                    notes.push(format!(
                        "{}: no input with rows at {}; kept {} rows as of {} from the committed file",
                        v.name,
                        tsv.display(),
                        b.rows.len(),
                        b.as_of
                    ));
                    blocks.push(b.clone());
                }
                None => notes.push(format!(
                    "{}: no input with rows at {} and no committed rows",
                    v.name,
                    tsv.display()
                )),
            }
            continue;
        };
        let stated = match as_of_file(&dir) {
            Ok(d) => d,
            Err(e) => {
                errors.push(format!("{}: {e}", v.name));
                continue;
            }
        };
        let read = mtime_days(&dir.join(v.catalog));
        let date = as_of
            .iter()
            .find(|(n, _)| n == v.name)
            .map(|(_, d)| *d)
            .or(stated)
            .or(read);
        let Some(date) = date else {
            errors.push(format!(
                "{}: no catalog at {} to date the facts; pass --as-of {}=<yyyy-mm-dd>",
                v.name,
                dir.join(v.catalog).display(),
                v.name
            ));
            continue;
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
            Ok(mut b) => {
                b.read_on = read.filter(|&r| r > date).map(iso_text);
                let claims = b.rows.iter().filter(|r| r.version != "-").count();
                notes.push(format!(
                    "{}: {} rows ({} with a BIOS release) as of {}{}{}",
                    v.name,
                    b.rows.len(),
                    claims,
                    b.as_of,
                    b.read_on
                        .as_ref()
                        .map(|d| format!(", read on {d}"))
                        .unwrap_or_default(),
                    if b.future.is_empty() {
                        String::new()
                    } else {
                        format!(
                            "; BIOS dated after the as-of date, kept without a BIOS claim: {}",
                            b.future
                                .iter()
                                .map(|(k, d)| format!("{k} {d}"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    }
                ));
                if let Some(old) = committed {
                    notes.extend(losses(v.name, &listed(old), &listed(&b)));
                }
                blocks.push(b);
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

pub fn run(args: &[String], root: &Path) -> bool {
    if args == ["--dates"] {
        return crate::envpins::require_clean("facts") && crate::factdates::run(root, today());
    }
    let o = match options(args, root) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("facts: {e}");
            return false;
        }
    };
    let oem = run_oem(&o);
    let boards = run_boards(&o);
    oem && boards
}

fn run_oem(o: &Options) -> bool {
    let previous = std::fs::read_to_string(&o.out).ok();
    let (blocks, notes) = match build(&o.input, previous.as_deref(), &o.as_of, today()) {
        Ok(x) => x,
        Err(errors) => {
            for e in errors {
                eprintln!("facts: {e}");
            }
            return false;
        }
    };
    for n in &notes {
        println!("facts: {n}");
    }
    write_checked(&o.out, previous.as_deref(), &render(&blocks))
}

fn run_boards(o: &Options) -> bool {
    let previous = std::fs::read_to_string(&o.boards_out).ok();
    let (blocks, notes) =
        match crate::boards::build(&o.boards_in, previous.as_deref(), &o.as_of, today()) {
            Ok(x) => x,
            Err(errors) => {
                for e in errors {
                    eprintln!("facts: boards: {e}");
                }
                return false;
            }
        };
    for n in &notes {
        println!("facts: boards: {n}");
    }
    write_checked(
        &o.boards_out,
        previous.as_deref(),
        &crate::boards::render(&blocks),
    )
}

/// Writes `text` to `out` unless it exceeds [`MAX_BYTES`] or equals the committed `previous` text.
fn write_checked(out: &Path, previous: Option<&str>, text: &str) -> bool {
    if text.len() > MAX_BYTES {
        eprintln!(
            "facts: {} would be {} bytes, more than the {MAX_BYTES}-byte limit: a more compact format is needed \
             (no row is dropped)",
            out.display(),
            text.len()
        );
        return false;
    }
    if previous == Some(text) {
        println!("facts: {} unchanged ({} bytes)", out.display(), text.len());
        return true;
    }
    if let Some(dir) = out.parent()
        && let Err(e) = std::fs::create_dir_all(dir)
    {
        eprintln!("facts: {}: {e}", dir.display());
        return false;
    }
    match std::fs::write(out, text) {
        Ok(()) => {
            println!("facts: wrote {} ({} bytes)", out.display(), text.len());
            true
        }
        Err(e) => {
            eprintln!("facts: {}: {e}", out.display());
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HP: Vendor = VENDORS[1];
    const LENOVO: Vendor = VENDORS[2];

    fn day(s: &str) -> i64 {
        iso_days(s).expect("date")
    }

    fn input(rows: &[&str]) -> String {
        let mut s = format!("{INPUT_HEADER}\n");
        for r in rows {
            s.push_str(r);
            s.push('\n');
        }
        s
    }

    #[test]
    fn iso_dates_are_validated_and_round_trip() {
        assert_eq!(iso_text(day("2026-10-06")), "2026-10-06");
        assert_eq!(iso_days("2026-02-30"), None);
        assert_eq!(iso_days("2026-1-06"), None);
        assert_eq!(iso_days("06/10/2026"), None);
    }

    #[test]
    fn a_valid_row_keeps_its_bios_release_and_cites_the_catalog_domain() {
        let text = input(&[
            "HP\t8870\tHP ZBook Fury 15 G8\t01.25.00\t2026-06-12\thttps://ftp.hp.com/pub/pcbios/8870/8870.xml",
        ]);
        let b = parse_input(&HP, &text, day("2026-10-06")).expect("valid");
        assert_eq!(
            b.rows,
            [Row {
                key: "8870".into(),
                model: "HP ZBook Fury 15 G8".into(),
                version: "01.25.00".into(),
                date: "2026-06-12".into(),
                source: "ftp.hp.com".into()
            }]
        );
    }

    #[test]
    fn a_bios_date_after_the_as_of_date_keeps_the_row_without_a_bios_claim() {
        let text = input(&[
            "HP\t8F81\tHP ProBook 4 G2iR\t01.03.00\t2026-10-30\thttps://ftp.hp.com/pub/pcbios/8F81/8F81.xml",
        ]);
        let b = parse_input(&HP, &text, day("2026-10-06")).expect("valid");
        assert_eq!(
            (b.rows[0].version.as_str(), b.future.clone()),
            ("-", vec![("8F81".to_owned(), "2026-10-30".to_owned())])
        );
    }

    #[test]
    fn invalid_rows_are_errors_never_dropped() {
        let rows = [
            "HP\t88G0\tModel\t01.00.00\t2026-01-01\thttps://ftp.hp.com/x",
            "HP\t8870\tModel\t01.00.00\t2026-01-01\thttp://ftp.hp.com/x",
            "HP\t8871\tModel\t01.00.00\t2026-01-01\thttps://example.com/x",
            "HP\t8872\tMod\u{e9}l\t01.00.00\t2026-01-01\thttps://ftp.hp.com/x",
            "HP\t8873\tModel\t01.00.00\t1999-12-31\thttps://ftp.hp.com/x",
            "HP\t8874\tModel\t01.00.00\t2026-01-01\thttps://ftp.hp.com/x",
            "HP\t8874\tModel\t01.00.00\t2026-01-01\thttps://ftp.hp.com/x",
            "Dell\t8875\tModel\t01.00.00\t2026-01-01\thttps://ftp.hp.com/x",
            "HP\t8876\tModel\t01.00.00\t2026-01-01",
        ];
        let errors = parse_input(&HP, &input(&rows), day("2026-10-06")).expect_err("invalid");
        assert_eq!(errors.len(), 8, "{errors:#?}");
    }

    #[test]
    fn lenovo_keys_are_alphanumeric_and_rows_without_a_single_bios_are_kept() {
        let text = input(&[
            "Lenovo\t21AH\tThinkPad T14 Gen 3\t1.48_1.28\t2026-07-01\thttps://download.lenovo.com/pccbbs/mobiles/n3buj24w.exe",
            "Lenovo\t13E1\tThinkCentre M75Q Gen 2 / ThinkCentre M75Q Gen 5\t-\t-\t-",
        ]);
        let b = parse_input(&LENOVO, &text, day("2026-10-06")).expect("valid");
        assert_eq!(b.rows.len(), 2);
        assert_eq!(b.rows[1].version, "-");
        assert!(
            parse_input(
                &LENOVO,
                &input(&["Lenovo\t21ah\tT14\t1.48\t2026-07-01\thttps://download.lenovo.com/x"]),
                0
            )
            .is_err()
        );
    }

    #[test]
    fn the_rendered_file_parses_back_to_the_same_blocks() {
        let hp = parse_input(
            &HP,
            &input(&[
                "HP\t8F81\tHP ProBook 4 G2iR\t01.03.00\t2026-10-30\thttps://ftp.hp.com/pub/pcbios/8F81/8F81.xml",
                "HP\t8870\tHP ZBook Fury 15 G8\t01.25.00\t2026-06-12\thttps://ftp.hp.com/pub/pcbios/8870/8870.xml",
            ]),
            day("2026-10-06"),
        )
        .expect("valid");
        let text = render(&[hp]);
        let back = parse_output(&text).expect("parses");
        assert_eq!(back.len(), 1);
        assert_eq!(render(&back), text);
        assert!(text.contains("# as_of\tHP\t2026-10-06\t"));
        assert!(text.contains("# future_bios\tHP\t8F81\t2026-10-30\n"));
    }

    #[test]
    fn a_vendor_without_input_keeps_its_committed_rows() {
        let dir = std::env::temp_dir().join(format!("perfy-xtask-facts-{}", std::process::id()));
        let committed = render(&[parse_input(
            &HP,
            &input(&["HP\t8870\tHP ZBook Fury 15 G8\t01.25.00\t2026-06-12\thttps://ftp.hp.com/x"]),
            day("2026-10-06"),
        )
        .expect("valid")]);
        let (blocks, notes) =
            build(&dir, Some(&committed), &[], day("2026-10-07")).expect("builds");
        assert_eq!(render(&blocks), committed);
        assert!(notes.iter().any(|n| n.starts_with("HP: no input")
            && n.ends_with("kept 1 rows as of 2026-10-06 from the committed file")));
    }

    /// Item 724: Dell's catalog is downloaded long after its own date; the facts are as of the catalog.
    #[test]
    fn the_date_beside_the_input_wins_over_the_day_of_the_download() {
        let dir = std::env::temp_dir().join(format!("perfy-facts-asof-{}", std::process::id()));
        let dell = dir.join("dell");
        std::fs::create_dir_all(dell.join("raw")).expect("dir");
        std::fs::write(
            dell.join("dell.tsv"),
            input(&[
                "Dell\t0A1F\tLatitude 7420\t1.20.0\t2026-05-14\thttps://downloads.dell.com/x.exe",
            ]),
        )
        .expect("write");
        std::fs::write(dell.join("raw").join("CatalogPC.cab"), "cab").expect("write");
        let as_of = |text: &str| {
            std::fs::write(dell.join("as_of.txt"), text).expect("write");
            build(&dir, None, &[], today())
        };
        let stated = as_of("2026-06-12\n");
        let bad = as_of("June 2026\n");
        std::fs::remove_file(dell.join("as_of.txt")).expect("remove");
        let downloaded = build(&dir, None, &[], today());
        let _ = std::fs::remove_dir_all(&dir);
        let (blocks, notes) = stated.expect("builds");
        let read = Some(iso_text(today()));
        assert_eq!(
            (blocks[0].as_of.as_str(), &blocks[0].read_on),
            ("2026-06-12", &read)
        );
        assert!(
            notes[0].contains(" as of 2026-06-12, read on "),
            "{notes:?}"
        );
        assert!(bad.is_err_and(|e| e[0].contains("is not an ISO date")));
        let (blocks, _) = downloaded.expect("builds");
        assert_eq!(
            (&blocks[0].as_of, &blocks[0].read_on),
            (&iso_text(today()), &None)
        );
    }

    /// 724: the day a catalog was read survives the file, so a vendor that keeps its committed rows keeps it too.
    #[test]
    fn the_day_a_catalog_was_read_is_kept_in_the_file() {
        let row = "HP\t8871\tModel\t01.02.00\t2026-05-01\thttps://ftp.hp.com/x";
        let mut block = parse_input(&HP, &input(&[row]), day("2026-06-12")).expect("valid");
        block.read_on = Some("2027-01-01".to_owned());
        let text = render(&[block.clone()]);
        assert!(text.contains("\n# read_on\tHP\t2027-01-01\n"), "{text}");
        assert_eq!(parse_output(&text), Ok(vec![block]));
        for bad in [
            "# read_on\tHP\t2027-01-01",
            "# as_of\tHP\t2026-06-12\tx\n# read_on\tHP\tlater",
        ] {
            assert!(parse_output(bad).is_err(), "{bad:?}");
        }
    }

    /// Item 724: an input with its header alone, or that lists an older release, never goes unnoticed.
    #[test]
    fn an_input_without_rows_keeps_the_committed_systems_and_losses_are_reported() {
        let row =
            |key: &str, bios: &str| format!("HP\t{key}\tModel {key}\t{bios}\thttps://ftp.hp.com/x");
        let (a, b) = (
            row("8871", "01.02.00\t2026-05-01"),
            row("8872", "01.01.00\t2026-04-01"),
        );
        let committed =
            render(&[parse_input(&HP, &input(&[&a, &b]), day("2026-10-06")).expect("valid")]);
        let dir = std::env::temp_dir().join(format!("perfy-facts-rows-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("hp")).expect("dir");
        let given = [("HP".to_owned(), day("2027-01-01"))];
        let with = |rows: &[&str]| {
            std::fs::write(dir.join("hp").join("hp.tsv"), input(rows)).expect("write");
            build(&dir, Some(&committed), &given, day("2027-01-01")).expect("builds")
        };
        let (blocks, notes) = with(&[]);
        let older = row("8871", "01.01.00\t2026-02-01");
        let (_, lost) = with(&[&older]);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(render(&blocks), committed);
        assert!(
            notes
                .iter()
                .any(|n| n.contains("kept 2 rows as of 2026-10-06"))
        );
        for expected in [
            "HP: 1 committed rows are not in the input: 8872",
            "HP: 1 rows list an older BIOS release than the committed one: 8871 (2026-02-01, was 2026-05-01)",
        ] {
            assert!(lost.iter().any(|n| n == expected), "{expected}: {lost:#?}");
        }
    }

    #[test]
    fn an_input_needs_a_catalog_date_or_an_explicit_as_of() {
        let dir =
            std::env::temp_dir().join(format!("perfy-xtask-facts-asof-{}", std::process::id()));
        let hp = dir.join("hp");
        std::fs::create_dir_all(&hp).expect("dir");
        std::fs::write(
            hp.join("hp.tsv"),
            input(&["HP\t8870\tHP ZBook Fury 15 G8\t01.25.00\t2026-06-12\thttps://ftp.hp.com/x"]),
        )
        .expect("write");
        let without = build(&dir, None, &[], day("2026-10-07"));
        let with = build(
            &dir,
            None,
            &[("HP".to_owned(), day("2026-10-06"))],
            day("2026-10-07"),
        );
        let _ = std::fs::remove_dir_all(&dir);
        assert!(without.is_err_and(|e| e.iter().any(|m| m.contains("--as-of HP="))));
        assert_eq!(with.expect("builds").0[0].as_of, "2026-10-06");
    }
}
