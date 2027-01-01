//! The built-in facts that end (item 724, BC-3986): every fact compiled into Perfy with a day after which it no longer
//! counts, in one list for the developer. `cargo xtask facts --dates` prints it, and `cargo xtask msi` names what ends
//! soon and refuses what has ended; both read it from the example `fact_dates` of this crate, because xtask links no
//! Perfy crate. The shipped programs do not use it. A fact that is a lower bound only ([`Fact::is_lower_bound_only`])
//! is listed without an end: nothing it says stops being true on a day.
//!
//! No date is written here: each comes from the fact itself ([`PlatformFacts::builtin`], [`MicrocodeGroup::fix`]) or
//! from the constants the library loaders read (`perfy_model::amd_runtime`, `perfy_model::nvml_runtime`). [`of`] takes
//! [`PlatformFacts`] apart field by field, so a new kind of fact does not compile until it is listed, and the tests
//! compare the list with the facts, with the `# as_of` lines of the data files and with the sources.

use super::boards::Vendor as BoardVendor;
use super::cpus::MicrocodeGroup;
use super::date::Date;
use super::facts::{Fact, PlatformFacts};
use super::oem::Vendor as OemVendor;
use perfy_model::time::Timestamp;
use perfy_model::{amd_runtime, nvml_runtime};

/// The columns of [`table`], which `xtask/src/factdates.rs` reads.
pub const COLUMNS: &str = "last_day\tas_of\tread_on\tfact\tafter\trefresh";

/// One fact, or the facts of one kind and source that share their dates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatedFact {
    /// What it is, in plain words.
    pub name: String,
    /// How many facts the entry stands for.
    pub count: usize,
    /// The day it was last checked, or the date its source states.
    pub as_of: Date,
    /// The day a source that states its own date was read.
    pub read_on: Option<Date>,
    /// The last day it counts; `None` for a lower bound only.
    pub last_day: Option<Date>,
    /// What Perfy does after that day, and always with a lower bound only.
    pub after: &'static str,
    /// How a developer refreshes it.
    pub refresh: String,
}

/// The texts of a kind of fact.
struct Kind {
    name: String,
    after: &'static str,
    refresh: String,
}

/// Every dated fact built into this Perfy, the first to end first and the lower bounds without an end last.
pub fn builtin() -> Vec<DatedFact> {
    let mut all = of(&PlatformFacts::builtin());
    all.extend(processor_groups());
    all.extend(library_windows());
    all.sort_by(|a, b| {
        (a.last_day.is_none(), a.last_day, &a.name).cmp(&(
            b.last_day.is_none(),
            b.last_day,
            &b.name,
        ))
    });
    all
}

/// The dated facts of `facts`: each that is not a fixed specification ([`Fact::fixed`]).
pub fn of(facts: &PlatformFacts) -> Vec<DatedFact> {
    // No `..`: a new field has to be listed here.
    let PlatformFacts {
        bios,
        microcode,
        memory,
        smr,
        slots,
        gpus,
        cpus,
        boards,
        oem,
        tools,
    } = facts;
    let mut out = Vec::new();
    add(&mut out, bios, Fact::confirms_current_until, |b| Kind {
        name: format!("newest BIOS releases of {} boards", b.vendor.name()),
        after: AFTER_BIOS,
        refresh: board_refresh(b.vendor),
    });
    add(
        &mut out,
        oem.iter().filter(|f| f.value.bios.is_some()),
        Fact::confirms_current_until,
        |s| Kind {
            name: format!("newest BIOS releases of {} systems", s.vendor.name()),
            after: AFTER_BIOS,
            refresh: run_fetcher(match s.vendor {
                OemVendor::Dell => "fetch-dell.ps1",
                OemVendor::Hp => "fetch-hp.ps1",
                OemVendor::Lenovo => "fetch-lenovo.ps1",
            }),
        },
    );
    add(&mut out, microcode, Fact::confirms_current_until, |m| {
        Kind {
            name: format!("first microcode with the fix of {}", m.advisory),
            after: AFTER_MICROCODE,
            refresh: set_in("the newest of AMD's security bulletins", "facts.rs"),
        }
    });
    add(&mut out, tools, Fact::confirms_current_until, |t| Kind {
        name: format!("first fixed version of {}", t.tool.name()),
        after: "Advice still compares the installed version with it, and adds that a later advisory may raise it",
        refresh: set_in(
            "the newest of the vendor's security advisories for it",
            "oemtool.rs",
        ),
    });
    add(&mut out, cpus, Fact::expires, |c| Kind {
        name: format!("processor line-up around the {}", c.cpu),
        after: "Advice says that this data expired and uses it for no processor purchase",
        refresh: set_in("AMD's product pages", "facts.rs"),
    });
    add(&mut out, boards, Fact::expires, |b| Kind {
        name: format!("memory slots and maximum of {} boards", b.vendor.name()),
        after: AFTER_UNUSED,
        refresh: board_refresh(b.vendor),
    });
    // Fixed specifications today; listed when one is given an end.
    let unfixed = |name: String| Kind {
        name,
        after: AFTER_UNUSED,
        refresh: set_in("the maker's product pages", "facts.rs"),
    };
    add(&mut out, memory, Fact::expires, |m| {
        unfixed(format!("official memory speeds of the {}", m.cpu))
    });
    add(&mut out, smr, Fact::expires, |d| {
        unfixed(format!("shingled recording of the disk {}", d.model))
    });
    add(&mut out, slots, Fact::expires, |s| {
        unfixed(format!("preferred memory slots of the {}", s.board))
    });
    add(&mut out, gpus, Fact::expires, |g| {
        unfixed(format!("memory specification of the {}", g.name))
    });
    out
}

const AFTER_BIOS: &str = "Perfy no longer says that an installed BIOS is the newest one (it still names a BIOS older \
                          than the release it knows)";
const AFTER_MICROCODE: &str = "Perfy no longer says that the processor's microcode is current (it still names one \
                               older than the fix)";
const AFTER_UNUSED: &str = "Advice no longer uses it";

/// The microcode fixes of the processor table, which the rules read from [`MicrocodeGroup`] itself.
fn processor_groups() -> Vec<DatedFact> {
    let mut out = Vec::new();
    let fixes = MicrocodeGroup::ALL.map(MicrocodeGroup::fix);
    add(&mut out, &fixes, Fact::confirms_current_until, |m| Kind {
        name: format!("first microcode with {}", m.advisory),
        after: AFTER_MICROCODE,
        refresh: set_in("the newest of Intel's microcode announcements", "cpus.rs"),
    });
    out
}

/// The driver libraries that Perfy accepts by signer and version until a date.
fn library_windows() -> [DatedFact; 2] {
    let window = |name: &str, reviewed, ends: i64, after, file: &str| DatedFact {
        name: name.to_owned(),
        count: 1,
        as_of: Date::of(Timestamp::from_secs(reviewed)),
        read_on: None,
        // The loader refuses the file after this second, a midnight: the last whole day is the one before.
        last_day: Some(Date::of(Timestamp::from_secs(ends.saturating_sub(1)))),
        after,
        refresh: format!(
            "audit the newest driver's file as the last audit in docs/security/audits did, then set the dates in \
             crates/perfy-model/src/{file}"
        ),
    };
    [
        window(
            "versions of AMD's driver libraries (amdadlx64.dll, atiadlxx.dll) that Perfy accepts",
            amd_runtime::WINDOW_AUDITED,
            amd_runtime::WINDOW_ENDS,
            "Perfy refuses both files, and the readings of AMD graphics cards that come from them stop",
            "amd_runtime.rs",
        ),
        window(
            "versions of NVIDIA's driver library (nvml.dll) that Perfy accepts",
            nvml_runtime::RANGE_REVIEWED,
            nvml_runtime::RANGE_ENDS,
            "Perfy refuses the file, and the readings of NVIDIA graphics cards that come from it stop",
            "nvml_runtime.rs",
        ),
    ]
}

/// Adds the facts that are not fixed, one entry per name and pair of dates.
fn add<'f, T: 'f>(
    out: &mut Vec<DatedFact>,
    facts: impl IntoIterator<Item = &'f Fact<T>>,
    last_day: impl Fn(&Fact<T>) -> Date,
    kind: impl Fn(&T) -> Kind,
) {
    for f in facts.into_iter().filter(|f| !f.is_fixed()) {
        let k = kind(&f.value);
        let last_day = (!f.is_lower_bound_only()).then(|| last_day(f));
        match out.iter_mut().find(|d| {
            d.name == k.name
                && d.as_of == f.as_of
                && d.read_on == f.read_on
                && d.last_day == last_day
        }) {
            Some(d) => d.count = d.count.saturating_add(1),
            None => out.push(DatedFact {
                name: k.name,
                count: 1,
                as_of: f.as_of,
                read_on: f.read_on,
                last_day,
                after: k.after,
                refresh: k.refresh,
            }),
        }
    }
}

fn run_fetcher(script: &str) -> String {
    format!(
        "run scripts/dev/facts/{script} as scripts/dev/facts/README.md describes, then `cargo xtask facts`"
    )
}

fn board_refresh(vendor: BoardVendor) -> String {
    run_fetcher(match vendor {
        BoardVendor::Asus => "fetch-asus.ps1",
        BoardVendor::Msi => "fetch-msi.ps1",
        BoardVendor::Colorful => "fetch-colorful.ps1",
        BoardVendor::Evga => "fetch-evga.ps1",
        BoardVendor::Maxsun => "fetch-maxsun.ps1",
        BoardVendor::Nzxt => "fetch-nzxt.ps1",
        BoardVendor::Supermicro => "fetch-supermicro.ps1",
        // ASRock has no fetcher yet; Gigabyte's pages are read in an assisted session.
        BoardVendor::Gigabyte | BoardVendor::Asrock => "gigabyte-assisted/crawl.mjs",
    })
}

fn set_in(source: &str, file: &str) -> String {
    format!(
        "read {source} again, then set the value and its date in crates/perfy-analyze/src/advice/{file}"
    )
}

/// The list as tab-separated lines under [`COLUMNS`], an entry of several facts with their number and `-` for a day that
/// does not apply.
pub fn table(facts: &[DatedFact]) -> String {
    let day = |d: Option<Date>| d.map_or_else(|| "-".to_owned(), |d| d.to_string());
    let mut out = format!("{COLUMNS}\n");
    for f in facts {
        let number = if f.count > 1 {
            format!(" ({})", f.count)
        } else {
            String::new()
        };
        out.push_str(&format!(
            "{}\t{}\t{}\t{}{number}\t{}\t{}\n",
            day(f.last_day),
            f.as_of,
            day(f.read_on),
            f.name,
            f.after,
            f.refresh
        ));
    }
    out
}

#[cfg(test)]
#[path = "fact_dates_tests.rs"]
mod tests;
